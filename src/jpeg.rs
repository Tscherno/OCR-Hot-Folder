//! Packs a JPEG tighter without touching the picture: its numbers are taken out, put in the
//! progressive order and written with Huffman tables made for this very picture. Decoding
//! gives exactly the same pixels, from about a fifth less data.

/// The same picture in fewer bytes, or `data` as it was if that is not possible.
pub fn repack(data: Vec<u8>) -> Vec<u8> {
    match progressive(&data) {
        Some(p) if p.len() < data.len() => p,
        _ => data,
    }
}

struct Component {
    id: u8,
    tables: (usize, usize),
    /// Coefficients of every 8x8 block in zigzag order.
    blocks: Vec<[i16; 64]>,
}

/// Length and symbol for the next 16 bits.
type Lookup = Vec<(u8, u8)>;

fn progressive(d: &[u8]) -> Option<Vec<u8>> {
    if d.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut out = d[..2].to_vec();
    let mut tables: [[Option<Lookup>; 4]; 2] = Default::default();
    let mut parts: Vec<Component> = Vec::new();
    let (mut w, mut h) = (0usize, 0usize);
    let mut at = 2;
    loop {
        let &[0xFF, marker, s1, s0] = d.get(at..at + 4)? else { return None };
        let size = usize::from(s1) << 8 | usize::from(s0);
        let body = d.get(at + 4..at + 2 + size)?;
        match marker {
            0xC0 => {
                let &[8, h1, h0, w1, w0, n, ref list @ ..] = body else { return None };
                (h, w) = (usize::from(h1) << 8 | usize::from(h0), usize::from(w1) << 8 | usize::from(w0));
                if w == 0 || h == 0 || !matches!(n, 1 | 3) || list.len() != n as usize * 3 || !parts.is_empty() {
                    return None;
                }
                for c in list.chunks(3) {
                    // All parts in full resolution, as our encoder writes them.
                    if c[1] != 0x11 {
                        return None;
                    }
                    parts.push(Component { id: c[0], tables: (0, 0), blocks: Vec::with_capacity(w.div_ceil(8) * h.div_ceil(8)) });
                }
                out.extend([0xFF, 0xC2]);
                out.extend(&d[at + 2..at + 2 + size]);
            }
            0xC4 => {
                let mut rest = body;
                while !rest.is_empty() {
                    let (class, id) = (usize::from(rest[0] >> 4), usize::from(rest[0] & 15));
                    let counts = rest.get(1..17)?;
                    let n: usize = counts.iter().map(|c| usize::from(*c)).sum();
                    *tables.get_mut(class)?.get_mut(id)? = Some(lookup(counts, rest.get(17..17 + n)?)?);
                    rest = &rest[17 + n..];
                }
            }
            0xDA => {
                let n = usize::from(*body.first()?);
                if n == 0 || n != parts.len() || body.len() != 2 * n + 4 {
                    return None;
                }
                for (p, c) in parts.iter_mut().zip(body[1..].chunks(2)) {
                    if p.id != c[0] {
                        return None;
                    }
                    p.tables = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
                }
                read_blocks(&d[at + 2 + size..], w.div_ceil(8) * h.div_ceil(8), &tables, &mut parts)?;
                break;
            }
            // Quantisation, resolution, comments: as they are.
            0xDB | 0xE0..=0xEF | 0xFE => out.extend(&d[at..at + 2 + size]),
            _ => return None,
        }
        at += 2 + size;
    }
    write_scans(&mut out, &parts);
    out.extend([0xFF, 0xD9]);
    Some(out)
}

fn lookup(counts: &[u8], symbols: &[u8]) -> Option<Lookup> {
    let mut t = vec![(0, 0); 1 << 16];
    let (mut code, mut next) = (0usize, symbols.iter());
    for (len, n) in (1u8..).zip(counts) {
        for _ in 0..*n {
            let from = code << (16 - len);
            t.get_mut(from..from + (1 << (16 - len)))?.fill((len, *next.next()?));
            code += 1;
        }
        code <<= 1;
    }
    Some(t)
}

/// The compressed data of a scan, without the zero bytes stuffed in after every FF.
struct Bits {
    data: Vec<u8>,
    at: usize,
    end: usize,
}

impl Bits {
    /// None if anything but the end of the picture follows (cut off, or in several scans).
    fn new(d: &[u8]) -> Option<Bits> {
        let mut data = Vec::with_capacity(d.len() + 8);
        let mut i = 0;
        loop {
            let b = *d.get(i)?;
            i += 1;
            if b == 0xFF {
                match *d.get(i)? {
                    0 => i += 1,
                    0xD9 => break,
                    _ => return None,
                }
            }
            data.push(b);
        }
        let end = data.len() * 8;
        data.extend([0xFF; 8]);
        Some(Bits { data, at: 0, end })
    }

    fn peek16(&self) -> usize {
        let b = &self.data[self.at / 8..self.at / 8 + 3];
        ((usize::from(b[0]) << 16 | usize::from(b[1]) << 8 | usize::from(b[2])) >> (8 - self.at % 8)) & 0xFFFF
    }

    fn skip(&mut self, n: u8) -> Option<()> {
        self.at += usize::from(n);
        (self.at <= self.end).then_some(())
    }

    fn symbol(&mut self, t: &Lookup) -> Option<u8> {
        let (len, symbol) = t[self.peek16()];
        self.skip(len)?;
        (len > 0).then_some(symbol)
    }

    /// A number of `n` bits as JPEG writes it: small ones are negative.
    fn number(&mut self, n: u8) -> Option<i32> {
        if n == 0 {
            return Some(0);
        }
        if n > 15 {
            return None;
        }
        let v = (self.peek16() >> (16 - n)) as i32;
        self.skip(n)?;
        Some(if v < 1 << (n - 1) { v - (1 << n) + 1 } else { v })
    }
}

fn read_blocks(d: &[u8], count: usize, tables: &[[Option<Lookup>; 4]; 2], parts: &mut [Component]) -> Option<()> {
    let mut bits = Bits::new(d)?;
    let mut last = [0i32; 3];
    for _ in 0..count {
        for (p, last) in parts.iter_mut().zip(&mut last) {
            let dc = tables[0].get(p.tables.0)?.as_ref()?;
            let ac = tables[1].get(p.tables.1)?.as_ref()?;
            let mut block = [0i16; 64];
            let n = bits.symbol(dc)?;
            *last += bits.number(n)?;
            block[0] = i16::try_from(*last).ok()?;
            let mut k = 1;
            while k < 64 {
                let s = bits.symbol(ac)?;
                match (s >> 4, s & 15) {
                    (15, 0) => k += 16,
                    (_, 0) => break,
                    (zeros, n) => {
                        k += usize::from(zeros);
                        *block.get_mut(k)? = bits.number(n)? as i16;
                        k += 1;
                    }
                }
            }
            p.blocks.push(block);
        }
    }
    // Only the padding of the last byte may be left.
    (bits.end - bits.at < 8).then_some(())
}

/// What a scan says: symbols, each with the table it belongs to and the bits that follow it.
#[derive(Default)]
struct Scan {
    tokens: Vec<(u8, u8, u16, u8)>,
    /// Blocks in a row that have nothing (more) in this band.
    empty: u16,
}

impl Scan {
    fn number(&mut self, table: u8, high: u8, v: i32) {
        let n = (32 - v.unsigned_abs().leading_zeros()) as u8;
        let bits = if v < 0 { v + (1 << n) - 1 } else { v };
        self.tokens.push((table, high | n, bits as u16, n));
    }

    fn end_run(&mut self) {
        if self.empty > 0 {
            let n = self.empty.ilog2() as u8;
            self.tokens.push((0, n << 4, self.empty - (1 << n), n));
            self.empty = 0;
        }
    }

    fn band(&mut self, block: &[i16]) {
        let mut zeros = 0;
        for v in block {
            if *v == 0 {
                zeros += 1;
                continue;
            }
            self.end_run();
            while zeros > 15 {
                self.tokens.push((0, 0xF0, 0, 0));
                zeros -= 16;
            }
            self.number(0, zeros << 4, i32::from(*v));
            zeros = 0;
        }
        if zeros > 0 {
            self.empty += 1;
            if self.empty == 0x7FFF {
                self.end_run();
            }
        }
    }

    /// Tables, header (`parts`: number of a component and its table) and data.
    fn write(mut self, out: &mut Vec<u8>, parts: &[(u8, u8)], from: u8, to: u8) {
        self.end_run();
        let class = u8::from(from > 0);
        let mut codes = [[(0u16, 0u8); 256]; 2];
        for (table, codes) in (0u8..).zip(&mut codes) {
            let mut often = [0u32; 256];
            self.tokens.iter().filter(|t| t.0 == table).for_each(|t| often[usize::from(t.1)] += 1);
            if often.iter().all(|n| *n == 0) {
                continue;
            }
            let (counts, symbols) = best_table(&often);
            out.extend([0xFF, 0xC4]);
            out.extend((19 + symbols.len() as u16).to_be_bytes());
            out.push(class << 4 | table);
            out.extend(counts);
            out.extend(&symbols);
            let (mut code, mut next) = (0u16, symbols.iter());
            for (len, n) in (1u8..).zip(counts) {
                for s in next.by_ref().take(usize::from(n)) {
                    codes[usize::from(*s)] = (code, len);
                    code += 1;
                }
                code <<= 1;
            }
        }
        out.extend([0xFF, 0xDA, 0, 6 + 2 * parts.len() as u8, parts.len() as u8]);
        for (id, table) in parts {
            out.extend([*id, if class == 0 { table << 4 } else { *table }]);
        }
        out.extend([from, to, 0]);
        let (mut held, mut n) = (0u64, 0u32);
        let mut put = |v: u16, len: u8| {
            held = held << len | u64::from(v);
            n += u32::from(len);
            while n >= 8 {
                n -= 8;
                let b = (held >> n) as u8;
                out.push(b);
                if b == 0xFF {
                    out.push(0);
                }
            }
        };
        for (table, symbol, bits, len) in self.tokens {
            let (code, code_len) = codes[usize::from(table)][usize::from(symbol)];
            put(code, code_len);
            put(bits, len);
        }
        put(0x7F, 7);
    }
}

fn write_scans(out: &mut Vec<u8>, parts: &[Component]) {
    let mut scan = Scan::default();
    let mut last = [0i32; 3];
    for i in 0..parts[0].blocks.len() {
        for (k, p) in parts.iter().enumerate() {
            let v = i32::from(p.blocks[i][0]);
            scan.number(u8::from(k > 0), 0, v - last[k]);
            last[k] = v;
        }
    }
    let ids: Vec<(u8, u8)> = parts.iter().enumerate().map(|(k, p)| (p.id, u8::from(k > 0))).collect();
    scan.write(out, &ids, 0, 0);
    for (from, to) in [(1u8, 5u8), (6, 63)] {
        for p in parts {
            let mut scan = Scan::default();
            p.blocks.iter().for_each(|b| scan.band(&b[usize::from(from)..=usize::from(to)]));
            scan.write(out, &[(p.id, 0)], from, to);
        }
    }
}

/// The shortest codes of at most 16 bits for symbols that occur this often: how many there are
/// of every length, and the symbols from the shortest to the longest (JPEG standard, K.2).
fn best_table(often: &[u32; 256]) -> ([u8; 16], Vec<u8>) {
    // One more symbol gets the code of only ones, which is not allowed.
    let mut freq = [0u64; 257];
    freq.iter_mut().zip(often).for_each(|(f, n)| *f = u64::from(*n));
    freq[256] = 1;
    let mut size = [0usize; 257];
    let mut group: Vec<Vec<usize>> = (0..257).map(|i| vec![i]).collect();
    loop {
        // The two rarest; of equal ones the last, so the extra symbol gets the longest code.
        let rarest = |not: usize| (0..257).filter(|i| *i != not && freq[*i] > 0).min_by_key(|i| (freq[*i], 256 - i));
        let Some(a) = rarest(usize::MAX) else { break };
        let Some(b) = rarest(a) else { break };
        freq[a] += freq[b];
        freq[b] = 0;
        let more = std::mem::take(&mut group[b]);
        group[a].extend(more);
        group[a].iter().for_each(|i| size[*i] += 1);
    }
    let mut counts = [0usize; 258];
    size.iter().filter(|s| **s > 0).for_each(|s| counts[*s] += 1);
    for i in (17..258).rev() {
        while counts[i] > 0 {
            let j = (1..i - 1).rev().find(|j| counts[*j] > 0).expect("a shorter code");
            counts[i] -= 2;
            counts[i - 1] += 1;
            counts[j + 1] += 2;
            counts[j] -= 1;
        }
    }
    let longest = (1..17).rev().find(|i| counts[*i] > 0).expect("at least one code");
    counts[longest] -= 1;
    let mut symbols: Vec<usize> = (0..256).filter(|i| size[*i] > 0).collect();
    symbols.sort_by_key(|i| (size[*i], *i));
    (std::array::from_fn(|i| counts[i + 1] as u8), symbols.into_iter().map(|s| s as u8).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ExtendedColorType::{L8, Rgb8};

    fn jpeg(raw: &[u8], w: u32, h: u32, quality: u8) -> Vec<u8> {
        let mut data = Vec::new();
        let kind = if raw.len() as u32 == w * h { L8 } else { Rgb8 };
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, quality).encode(raw, w, h, kind).unwrap();
        data
    }

    fn pixels(data: &[u8]) -> Vec<u8> {
        image::load_from_memory_with_format(data, image::ImageFormat::Jpeg).unwrap().into_bytes()
    }

    #[test]
    fn repacked_pictures_have_the_same_pixels() {
        let mut seed = 7u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        for (w, h) in [(1, 1), (8, 8), (17, 9), (640, 401)] {
            for parts in [1, 3] {
                for kind in 0..4 {
                    let raw: Vec<u8> = (0..w * h * parts)
                        .map(|i| match kind {
                            0 => 255,
                            1 => noise(),
                            // Text: long empty stretches between hard edges.
                            2 => if i / parts % w % 97 < 9 && i / parts / w % 60 < 20 { 0 } else { 255 },
                            _ => (i / parts % w / 3 + i / parts / w / 2) as u8,
                        })
                        .collect();
                    for quality in [5, 45, 100] {
                        let old = jpeg(&raw, w, h, quality);
                        let new = progressive(&old).unwrap_or_else(|| panic!("{w}x{h} {parts} {kind} {quality}"));
                        assert!(pixels(&old) == pixels(&new), "{w}x{h} {parts} {kind} {quality}");
                        if w == 640 {
                            assert!(new.len() < old.len(), "{} < {}: {parts} {kind} {quality}", new.len(), old.len());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rare_symbols_get_codes_of_at_most_16_bits() {
        // Fibonacci numbers make the longest codes there are.
        let mut often = [0u32; 256];
        let (mut a, mut b) = (1, 1);
        for n in often.iter_mut().take(40) {
            *n = a;
            (a, b) = (b, a + b);
        }
        let (counts, symbols) = best_table(&often);
        assert_eq!((counts.iter().map(|c| usize::from(*c)).sum::<usize>(), symbols.len()), (40, 40));
        // All codes fit, and the one of only ones stays free.
        let used: u32 = (1..).zip(counts).map(|(len, n)| u32::from(n) << (16 - len)).sum();
        assert!(used < 1 << 16, "{used}");
        // 38 and all the rarer ones together weigh as much as 39: either may come first.
        assert!(symbols[..2].contains(&39), "{symbols:?}");
    }

    #[test]
    fn what_is_not_understood_stays_as_it_is() {
        let good = jpeg(&[128; 64 * 64], 64, 64, 45);
        for cut in [0, 1, 5, 30, good.len() / 2, good.len() - 2, good.len() - 1] {
            assert!(progressive(&good[..cut]).is_none(), "{cut}");
            assert_eq!(repack(good[..cut].to_vec()), good[..cut]);
        }
        let done = progressive(&good).unwrap();
        assert!(progressive(&done).is_none(), "progressive already");
    }
}
