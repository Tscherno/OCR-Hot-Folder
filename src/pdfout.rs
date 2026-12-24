//! PDF writer: page images plus an invisible, selectable text layer, PDF/A-2b and AES-256
//! password protection.
//!
//! The text layer uses a composite font whose embedded TrueType program has only empty
//! glyphs: every character the recogniser can produce (Polish, Czech, Greek, symbols, …)
//! is written with its Unicode value, and the font is embedded as PDF/A requires.

use crate::model::{PdfOptions, PdfSize};
use crate::ocr::{self, PageText};
use crate::tr;
use chrono::{Datelike, Timelike};
use image::{imageops, RgbImage};
use pdf_writer::types::{CidFontType, FontFlags, OutputIntentSubtype, Predictor, SystemInfo, TextRenderingMode, UnicodeCmap};
use pdf_writer::{Content, Date, Filter, Finish, Name, Pdf, Rect, Ref, Str, TextStr};
use std::collections::HashMap;

/// A page for `write_pdf` (tests): image, resolution and recognised text.
#[cfg(test)]
pub struct PdfPage<'a> {
    pub img: &'a RgbImage,
    pub dpi: f32,
    pub text: Option<&'a PageText>,
}

/// JPEG quality and highest resolution of the pictures.
fn picture_settings(size: PdfSize) -> (u8, f32) {
    match size {
        PdfSize::Small => (30, 200.0),
        PdfSize::Balanced | PdfSize::Lossless => (45, 300.0),
    }
}

/// Shades of grey in which coloured print keeps its contrast: light blue letters would nearly
/// vanish by brightness alone. Yellow stays light, marked text must remain readable.
fn grayscale(img: &RgbImage) -> image::GrayImage {
    image::GrayImage::from_fn(img.width(), img.height(), |x, y| {
        let [r, g, b] = img.get_pixel(x, y).0.map(|v| v as f32);
        let bright = 0.299 * r + 0.587 * g + 0.114 * b;
        let colour = ((r.max(g).max(b) - r.min(g).min(b) - 16.) / 48.).clamp(0., 1.);
        image::Luma([(bright + (r.min(g) - bright).min(0.) * 0.5 * colour).round() as u8])
    })
}

/// WinAnsi code of a character, if it has one (used to look up its Helvetica width).
fn winansi(c: char) -> Option<u8> {
    Some(match c {
        ' '..='~' => c as u8,
        '\u{a0}'..='\u{ff}' => c as u32 as u8,
        '€' => 0x80,
        '‚' => 0x82,
        'ƒ' => 0x83,
        '„' => 0x84,
        '…' => 0x85,
        '†' => 0x86,
        '‡' => 0x87,
        'ˆ' => 0x88,
        '‰' => 0x89,
        'Š' => 0x8a,
        '‹' => 0x8b,
        'Œ' => 0x8c,
        'Ž' => 0x8e,
        '‘' => 0x91,
        '’' => 0x92,
        '“' => 0x93,
        '”' => 0x94,
        '•' => 0x95,
        '–' => 0x96,
        '—' => 0x97,
        '˜' => 0x98,
        '™' => 0x99,
        'š' => 0x9a,
        '›' => 0x9b,
        'œ' => 0x9c,
        'ž' => 0x9e,
        'Ÿ' => 0x9f,
        _ => return None,
    })
}

/// Helvetica advance widths (1/1000 em) of the WinAnsi codes 32..=255, from the standard
/// font metrics. They are also written into the PDF, so every reader places the invisible
/// text exactly where it was measured (word ends never run into the next word).
const HELV_WIDTHS: [u16; 224] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, // 32
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, // 48
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, // 64
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, // 80
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, // 96
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584, 350, // 112
    556, 350, 222, 556, 333, 1000, 556, 556, 333, 1000, 667, 333, 1000, 350, 611, 350, // 128
    350, 222, 222, 333, 333, 350, 556, 1000, 333, 1000, 500, 333, 944, 350, 500, 667, // 144
    278, 333, 556, 556, 556, 556, 260, 556, 333, 737, 370, 556, 584, 333, 737, 333, // 160
    400, 584, 333, 333, 333, 556, 537, 278, 333, 333, 365, 556, 834, 834, 834, 611, // 176
    667, 667, 667, 667, 667, 667, 1000, 722, 667, 667, 667, 667, 278, 278, 278, 278, // 192
    722, 722, 778, 778, 778, 778, 778, 584, 778, 722, 722, 722, 722, 667, 667, 611, // 208
    556, 556, 556, 556, 556, 556, 889, 500, 556, 556, 556, 556, 278, 278, 278, 278, // 224
    556, 556, 556, 556, 556, 556, 556, 584, 611, 556, 556, 556, 556, 500, 556, 500, // 240
];

/// Advance width (1/1000 em) given to a character in the text layer: Helvetica's where it
/// has one, otherwise a typical width for the kind of character. Only the proportions
/// matter: every word is stretched to the width of its box on the page.
fn char_width(c: char) -> u16 {
    match winansi(c) {
        Some(b) if b >= 32 => HELV_WIDTHS[(b - 32) as usize],
        _ if c.is_uppercase() => 667,
        _ if c.is_alphanumeric() => 556,
        _ => 584,
    }
}

/// The text layer's font as it fills up while pages are written: characters get
/// character ids (CIDs) 1, 2, … in order of first use; every distinct width gets one empty
/// glyph, so the widths in the PDF and in the embedded font program agree exactly.
#[derive(Default)]
struct TextFont {
    cid_of: HashMap<char, u16>,
    /// Per CID - 1: the character and its glyph.
    chars: Vec<char>,
    gids: Vec<u16>,
    /// Per glyph id - 1: its advance width.
    advances: Vec<u16>,
}

impl TextFont {
    /// The text as two-byte CIDs and its natural width (1/1000 em). Control characters
    /// are left out.
    fn encode(&mut self, s: &str) -> (Vec<u8>, f32) {
        let (mut bytes, mut width) = (Vec::with_capacity(s.len() * 2), 0f32);
        for c in s.chars().filter(|c| !c.is_control() && !matches!(c, '\u{FEFF}' | '\u{FFFE}' | '\u{FFFF}')) {
            let Some(cid) = self.cid(c) else { continue };
            bytes.extend_from_slice(&cid.to_be_bytes());
            width += self.advances[self.gids[cid as usize - 1] as usize - 1] as f32;
        }
        (bytes, width)
    }

    fn cid(&mut self, c: char) -> Option<u16> {
        if let Some(&cid) = self.cid_of.get(&c) {
            return Some(cid);
        }
        // CID 0 stays unused (it would mean .notdef); 65535 ids are more than any page needs.
        let cid = u16::try_from(self.chars.len() + 1).ok().filter(|c| *c < u16::MAX)?;
        let w = char_width(c);
        let gid = match self.advances.iter().position(|a| *a == w) {
            Some(i) => i as u16 + 1,
            None => {
                self.advances.push(w);
                self.advances.len() as u16
            }
        };
        self.cid_of.insert(c, cid);
        self.chars.push(c);
        self.gids.push(gid);
        Some(cid)
    }

    /// The font program: glyph 0 is a .notdef box, glyphs 1.. are empty with the advances.
    fn program(&self) -> Vec<u8> {
        let mut adv = vec![500u16];
        adv.extend_from_slice(&self.advances);
        empty_truetype(&adv)
    }

    /// CIDToGIDMap: two bytes (the glyph id) per CID, starting with CID 0.
    fn cid_to_gid(&self) -> Vec<u8> {
        let mut v = vec![0u8, 0];
        for g in &self.gids {
            v.extend_from_slice(&g.to_be_bytes());
        }
        v
    }
}

const TEXT_FONT_NAME: &[u8] = b"OCRInvisible";
const ASCENT: i16 = 1040;
const DESCENT: i16 = -293;

fn ttf_checksum(d: &[u8]) -> u32 {
    d.chunks(4).fold(0u32, |s, ch| {
        let mut b = [0u8; 4];
        b[..ch.len()].copy_from_slice(ch);
        s.wrapping_add(u32::from_be_bytes(b))
    })
}

/// A minimal TrueType font (unitsPerEm 1000) with one glyph per advance width: glyph 0 is a
/// rectangle (.notdef), the others are empty. Hand-packed, so no font file is shipped.
fn empty_truetype(adv: &[u16]) -> Vec<u8> {
    fn u16s(v: &mut Vec<u8>, xs: &[i32]) {
        for x in xs {
            v.extend_from_slice(&(*x as u16).to_be_bytes());
        }
    }
    fn u32s(v: &mut Vec<u8>, xs: &[u32]) {
        for x in xs {
            v.extend_from_slice(&x.to_be_bytes());
        }
    }
    let n = adv.len() as i32;
    let (asc, dsc) = (ASCENT as i32, DESCENT as i32);
    // glyf: a 400 x 700 box for .notdef (one contour, four on-curve points).
    let mut glyf = Vec::new();
    u16s(&mut glyf, &[1, 50, 0, 450, 700, 3, 0]);
    glyf.extend_from_slice(&[1, 1, 1, 1]);
    u16s(&mut glyf, &[50, 0, 400, 0, 0, 700, 0, -700]);
    glyf.extend_from_slice(&[0, 0]);
    let mut loca = Vec::new();
    u32s(&mut loca, &[0]);
    for _ in 0..n {
        u32s(&mut loca, &[glyf.len() as u32]);
    }
    let mut head = Vec::new();
    u32s(&mut head, &[0x0001_0000, 0x0001_0000, 0, 0x5F0F_3CF5]);
    u16s(&mut head, &[0x000B, 1000]);
    head.extend_from_slice(&3_786_825_600u64.to_be_bytes()); // created: 2024-01-01
    head.extend_from_slice(&3_786_825_600u64.to_be_bytes()); // modified
    u16s(&mut head, &[50, 0, 450, 700, 0, 8, 2, 1, 0]); // bbox, style, ppem, direction, long loca
    let max_adv = *adv.iter().max().unwrap_or(&500) as i32;
    let mut hhea = Vec::new();
    u32s(&mut hhea, &[0x0001_0000]);
    u16s(&mut hhea, &[asc, dsc, 0, max_adv, 0, 50, 450, 1, 0, 0, 0, 0, 0, 0, 0, n]);
    let mut hmtx = Vec::new();
    for (i, a) in adv.iter().enumerate() {
        u16s(&mut hmtx, &[*a as i32, if i == 0 { 50 } else { 0 }]);
    }
    let mut maxp = Vec::new();
    u32s(&mut maxp, &[0x0001_0000]);
    u16s(&mut maxp, &[n, 4, 1, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
    let mut post = Vec::new();
    u32s(&mut post, &[0x0003_0000, 0]);
    u16s(&mut post, &[-100, 50]);
    u32s(&mut post, &[0, 0, 0, 0, 0]);
    let avg = if n > 1 { adv[1..].iter().map(|a| *a as i32).sum::<i32>() / (n - 1) } else { 500 };
    let mut os2 = Vec::new();
    u16s(&mut os2, &[4, avg, 400, 5, 0, 650, 600, 0, 75, 650, 600, 0, 350, 50, 259, 0]);
    os2.extend_from_slice(&[0; 10]); // PANOSE
    u32s(&mut os2, &[0, 0, 0, 0]);
    os2.extend_from_slice(b"NONE");
    u16s(&mut os2, &[0x0040, 0x20, 0x20, asc, dsc, 0, asc, -dsc]);
    u32s(&mut os2, &[1, 0]);
    u16s(&mut os2, &[500, 718, 0, 0x20, 1]);
    // cmap: an empty Windows Unicode subtable (the PDF maps characters itself).
    let mut cmap = Vec::new();
    u16s(&mut cmap, &[0, 1, 3, 1]);
    u32s(&mut cmap, &[12]);
    u16s(&mut cmap, &[4, 24, 0, 2, 2, 0, 0, 0xFFFF, 0, 0xFFFF, 1, 0]);
    let names = [(1, "OCR Invisible"), (2, "Regular"), (3, "OCRInvisible"), (4, "OCR Invisible"), (6, "OCRInvisible")];
    let (mut recs, mut strings) = (Vec::new(), Vec::new());
    for (id, text) in names {
        let b: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
        u16s(&mut recs, &[3, 1, 0x409, id, b.len() as i32, strings.len() as i32]);
        strings.extend_from_slice(&b);
    }
    let mut name = Vec::new();
    u16s(&mut name, &[0, names.len() as i32, 6 + 12 * names.len() as i32]);
    name.extend_from_slice(&recs);
    name.extend_from_slice(&strings);
    let tables: [(&[u8; 4], &[u8]); 10] = [
        (b"OS/2", &os2),
        (b"cmap", &cmap),
        (b"glyf", &glyf),
        (b"head", &head),
        (b"hhea", &hhea),
        (b"hmtx", &hmtx),
        (b"loca", &loca),
        (b"maxp", &maxp),
        (b"name", &name),
        (b"post", &post),
    ];
    let mut out = Vec::new();
    u32s(&mut out, &[0x0001_0000]);
    u16s(&mut out, &[tables.len() as i32, 128, 3, 32]);
    let mut off = 12 + 16 * tables.len();
    let mut head_at = 0;
    for (tag, d) in &tables {
        out.extend_from_slice(&tag[..]);
        u32s(&mut out, &[ttf_checksum(d), off as u32, d.len() as u32]);
        if *tag == b"head" {
            head_at = off;
        }
        off += d.len().div_ceil(4) * 4;
    }
    for (_, d) in &tables {
        out.extend_from_slice(d);
        out.resize(out.len().div_ceil(4) * 4, 0);
    }
    let adj = 0xB1B0_AFBAu32.wrapping_sub(ttf_checksum(&out));
    out[head_at + 8..head_at + 12].copy_from_slice(&adj.to_be_bytes());
    out
}

/// A small sRGB display profile (ICC v2.1, matrix and sampled sRGB curve) for the PDF/A
/// output intent, built from constants: 2540 bytes, no third-party profile shipped.
fn srgb_icc() -> Vec<u8> {
    fn be32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_be_bytes());
    }
    fn pad4(v: &mut Vec<u8>) {
        while v.len() % 4 != 0 {
            v.push(0);
        }
    }
    fn xyz(t: [u32; 3]) -> Vec<u8> {
        let mut v = b"XYZ \0\0\0\0".to_vec();
        for x in t {
            be32(&mut v, x);
        }
        v
    }
    const DESC: &[u8] = b"sRGB IEC61966-2.1 (compatible)";
    const CPRT: &[u8] = b"No copyright, use freely";
    const N: usize = 1024;
    let mut desc = b"desc\0\0\0\0".to_vec();
    be32(&mut desc, DESC.len() as u32 + 1);
    desc.extend_from_slice(DESC);
    desc.push(0);
    be32(&mut desc, 0);
    be32(&mut desc, 0);
    desc.extend_from_slice(&[0, 0]);
    desc.push(0);
    desc.extend_from_slice(&[0u8; 67]);
    let mut cprt = b"text\0\0\0\0".to_vec();
    cprt.extend_from_slice(CPRT);
    cprt.push(0);
    let mut trc = b"curv\0\0\0\0".to_vec();
    be32(&mut trc, N as u32);
    for i in 0..N {
        let x = i as f64 / (N - 1) as f64;
        let lin = if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
        trc.extend_from_slice(&((lin * 65535.0 + 0.5).floor() as u16).to_be_bytes());
    }
    // (signature, data); None shares the previous tag's data (the three curves).
    let tags: [(&[u8; 4], Option<Vec<u8>>); 9] = [
        (b"desc", Some(desc)),
        (b"cprt", Some(cprt)),
        (b"wtpt", Some(xyz([0x0000_F351, 0x0001_0000, 0x0001_16CC]))),
        (b"rXYZ", Some(xyz([0x0000_6FA2, 0x0000_38F5, 0x0000_0390]))),
        (b"gXYZ", Some(xyz([0x0000_6299, 0x0000_B785, 0x0000_18DA]))),
        (b"bXYZ", Some(xyz([0x0000_24A0, 0x0000_0F84, 0x0000_B6CF]))),
        (b"rTRC", Some(trc)),
        (b"gTRC", None),
        (b"bTRC", None),
    ];
    let base = 128 + 4 + 12 * tags.len();
    let (mut data, mut table) = (Vec::new(), Vec::new());
    be32(&mut table, tags.len() as u32);
    let mut last = (0u32, 0u32);
    for (sig, d) in tags.iter() {
        if let Some(d) = d {
            last = ((base + data.len()) as u32, d.len() as u32);
            data.extend_from_slice(d);
            pad4(&mut data);
        }
        table.extend_from_slice(&sig[..]);
        be32(&mut table, last.0);
        be32(&mut table, last.1);
    }
    let total = (base + data.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    be32(&mut out, total);
    be32(&mut out, 0);
    be32(&mut out, 0x0210_0000);
    out.extend_from_slice(b"mntrRGB XYZ ");
    for f in [2026u16, 1, 1, 0, 0, 0] {
        out.extend_from_slice(&f.to_be_bytes());
    }
    out.extend_from_slice(b"acsp");
    for _ in 0..4 {
        be32(&mut out, 0); // platform, flags, manufacturer, model
    }
    out.extend_from_slice(&[0u8; 8]);
    be32(&mut out, 0);
    for x in [0x0000_F6D6, 0x0001_0000, 0x0000_D32D] {
        be32(&mut out, x); // D50
    }
    be32(&mut out, 0);
    out.extend_from_slice(&[0u8; 44]);
    out.extend_from_slice(&table);
    out.extend_from_slice(&data);
    out
}

enum Encoded {
    /// `filtered`: with PNG filters.
    Lossless { data: Vec<u8>, gray: bool, filtered: bool },
    Jpeg { data: Vec<u8>, gray: bool },
    Bilevel(OneBit),
}

/// Rows of one bit per pixel, 0 is black: fax compressed (CCITT group 4), or Flate where
/// that is shorter. Both keep every pixel. Not JBIG2, which has a bad name in archives.
struct OneBit {
    data: Vec<u8>,
    fax: bool,
}

impl OneBit {
    fn new(raw: &[u8], w: u32, h: u32) -> OneBit {
        let flate = OneBit { data: miniz_oxide::deflate::compress_to_vec_zlib(raw, 7), fax: false };
        let Some(width) = u16::try_from(w).ok().filter(|w| *w < 1 << 15) else { return flate };
        let mut fax = fax::encoder::Encoder::new(fax::VecWriter::new());
        for row in raw.chunks(w.div_ceil(8) as usize).take(h as usize) {
            let dots = (0..w as usize).map(|x| if row[x / 8] & (0x80 >> (x % 8)) == 0 { fax::Color::Black } else { fax::Color::White });
            let Ok(()) = fax.encode_line(dots, width);
        }
        let Ok(writer) = fax.finish();
        let data = writer.finish();
        if data.len() < flate.data.len() { OneBit { data, fax: true } } else { flate }
    }

    fn describe(&self, x: &mut pdf_writer::writers::ImageXObject, w: u32, h: u32) {
        if self.fax {
            x.filter(Filter::CcittFaxDecode);
            x.decode_parms().k(-1).columns(w as i32).rows(h as i32);
        } else {
            x.filter(Filter::FlateDecode);
        }
        x.width(w as i32);
        x.height(h as i32);
        x.bits_per_component(1);
    }
}

/// A page of nothing but black print on white, as one bit per pixel in twice the resolution:
/// that keeps the smooth edges, without the shadows of a JPEG and at a fraction of its size.
/// None if anything would be lost by it: shades and pictures.
fn fine_print(g: &image::GrayImage) -> Option<(Vec<u8>, u32, u32)> {
    const BLOCK: usize = 16;
    let (w, h) = (g.width() as usize, g.height() as usize);
    let g = g.as_raw();
    let row = (2 * w).div_ceil(8);
    let mut raw = vec![0xFFu8; row * 2 * h];
    let (nx, ny) = (w.div_ceil(BLOCK), h.div_ceil(BLOCK));
    // How much darker or brighter a block becomes, and its pixels that vanish.
    let (mut change, mut lost) = (vec![0i32; nx * ny], vec![0u32; nx * ny]);
    // Cubic interpolation (Catmull-Rom) a quarter of a pixel beside the middle, times 128.
    const NEAR: [i32; 4] = [-9, 111, 29, -3];
    let mut line = vec![0i32; w + 4];
    for y in 0..h {
        for lower in 0..2 {
            // The upper half looks at the rows y+1, y, y-1, y-2, the lower one at y-1 to y+2.
            let rows: [&[u8]; 4] = std::array::from_fn(|i| {
                let r = if lower == 1 { (y + i).saturating_sub(1) } else { (y + 1).saturating_sub(i) }.min(h - 1);
                &g[r * w..(r + 1) * w]
            });
            // Two more pixels on either side.
            for x in 0..w {
                line[x + 2] = (0..4).map(|i| NEAR[i] * i32::from(rows[i][x])).sum();
            }
            (line[0], line[1], line[w + 2], line[w + 3]) = (line[2], line[2], line[w + 1], line[w + 1]);
            let bits = &mut raw[(2 * y + lower) * row..][..row];
            for x in 0..w {
                let around = &line[x..x + 5];
                let left: i32 = (0..4).map(|i| NEAR[i] * around[3 - i]).sum();
                let right: i32 = (0..4).map(|i| NEAR[i] * around[1 + i]).sum();
                for (x2, v) in [(2 * x, left), (2 * x + 1, right)] {
                    // Darker than 127.5
                    if v < 255 * 64 * 128 {
                        bits[x2 / 8] &= !(0x80 >> (x2 % 8));
                        change[y / BLOCK * nx + x / BLOCK] -= 255;
                    }
                }
            }
        }
        for x in 0..w {
            let v = g[y * w + x];
            change[y / BLOCK * nx + x / BLOCK] += 4 * (255 - i32::from(v));
        }
    }
    // Measured: black-and-white scans stay below 14, with single blocks up to 18; grey areas
    // begin at 24.
    let mut changes: Vec<i32> = change.iter().map(|c| c.abs() / (4 * BLOCK * BLOCK) as i32).collect();
    changes.sort_unstable();
    let most = |share: usize| changes[changes.len() - 1 - changes.len() / share];
    if most(usize::MAX) > 20 || most(1000) > 14 {
        return None;
    }
    // Thin strokes may have vanished or run together. The rim of the sheet does not count, it is often half covered.
    let first = raw.clone();
    let black = |raw: &[u8], x: usize, y: usize| raw[y * row + x / 8] & (0x80 >> (x % 8)) == 0;
    // Is anything of that colour left within so many quarters around the pixel?
    let near = |raw: &[u8], x: usize, y: usize, ink: bool, far: usize| {
        black(raw, 2 * x, 2 * y) == ink || (2 * y - far..2 * y + 2 + far).any(|y| (2 * x - far..2 * x + 2 + far).any(|x| black(raw, x, y) == ink))
    };
    for y in 2..h.saturating_sub(2) {
        for x in 2..w.saturating_sub(2) {
            let at = |x: usize, y: usize| i32::from(g[y * w + x]);
            let v = at(x, y);
            let is = (0..4).filter(|i| black(&first, 2 * x + i % 2, 2 * y + i / 2)).count() as i32;
            // The middle of a thin stroke: lighter on both sides (or darker, for a white one).
            let stroke = |sign: i32| {
                [(1, 0, 0), (0, 1, 0), (1, 1, 16), (1, -1, 16)].iter().any(|&(dx, dy, least)| {
                    let side = |s: isize| sign * (at(x.wrapping_add_signed(s * dx), y.wrapping_add_signed(s * dy)) - v);
                    let (a, b) = (side(1), side(-1));
                    a.min(b) >= least && a.max(b) >= 32
                })
            };
            let gone = if v < 238 && is == 0 && !near(&first, x, y, true, 4) {
                Some(true)
            } else if v > 17 && is == 4 && !near(&first, x, y, false, 4) {
                Some(false)
            } else {
                None
            };
            let thin = is == 0 && v <= 208 && stroke(1) || is == 4 && v >= 47 && stroke(-1);
            // Black in quarters of the pixel, times 255: a whole quarter off or more. The pale rims
            // of thin rules count, without them those look patchy.
            let off = (4 * (255 - v) - 255 * is).abs() > 254;
            if gone.is_none() && !thin && !off {
                continue;
            }
            let shade = (4 * (255 - v) + 127) / 255;
            let parts = match gone {
                Some(true) => shade.max(1),
                Some(false) => shade.min(3),
                None => shade,
            } as usize;
            // Drawn again: as much of the pixel as its shade tells, where it is darkest. Equal
            // quarters are taken along the line, not across it.
            let flat = (at(x - 1, y) - v).abs() + (at(x + 1, y) - v).abs() < (at(x, y - 1) - v).abs() + (at(x, y + 1) - v).abs();
            let mut quarters: [(i32, usize); 4] = std::array::from_fn(|i| {
                let (right, lower) = if flat { (i % 2, i / 2) } else { (i / 2, i % 2) };
                let from = |c: usize, d: usize, far: usize| if far == 1 { c + d - 1 } else { c + 1 - d };
                let sum = (0..16).map(|k| NEAR[k % 4] * NEAR[k / 4] * at(from(x, k % 4, right), from(y, k / 4, lower))).sum();
                (sum, i)
            });
            quarters.sort_unstable();
            for (k, &(_, i)) in quarters.iter().enumerate() {
                let (right, lower) = if flat { (i % 2, i / 2) } else { (i / 2, i % 2) };
                let (x, y) = (2 * x + right, 2 * y + lower);
                let bit = 0x80 >> (x % 8);
                if k < parts { raw[y * row + x / 8] &= !bit } else { raw[y * row + x / 8] |= bit }
            }
            lost[y / BLOCK * nx + x / BLOCK] += u32::from(gone.is_some());
        }
    }
    // Clearly grey or bright, and still nothing of it to be seen.
    let mut missing = 0;
    for y in 2..h.saturating_sub(2) {
        for x in 2..w.saturating_sub(2) {
            let v = g[y * w + x];
            missing += u32::from(v <= 191 && !near(&raw, x, y, true, 2) || v >= 64 && !near(&raw, x, y, false, 2));
        }
    }
    // Blocks full of vanished pixels are no lines but a shade.
    let kept = missing <= 20 && lost.iter().filter(|n| **n >= 96).count() <= 2;
    kept.then_some((raw, 2 * w as u32, 2 * h as u32))
}

/// Rows with the difference to their neighbours where that is shorter (PNG filters): the same
/// pixels, but far easier to compress.
fn predicted(raw: &[u8], row: usize, step: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / row.max(1) + 1);
    let blank = vec![0u8; row];
    let mut above = &blank[..];
    let mut tries: [Vec<u8>; 5] = Default::default();
    for line in raw.chunks(row) {
        let left = |i: usize| if i >= step { line[i - step] } else { 0 };
        let corner = |i: usize| if i >= step { above[i - step] } else { 0 };
        for (kind, t) in tries.iter_mut().enumerate() {
            t.clear();
            t.extend((0..line.len()).map(|i| {
                line[i].wrapping_sub(match kind {
                    0 => 0,
                    1 => left(i),
                    2 => above[i],
                    3 => ((u16::from(left(i)) + u16::from(above[i])) / 2) as u8,
                    _ => {
                        let (a, b, c) = (i32::from(left(i)), i32::from(above[i]), i32::from(corner(i)));
                        let [pa, pb, pc] = [a, b, c].map(|v| (a + b - c - v).abs());
                        (if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }) as u8
                    }
                })
            }));
        }
        let cost = |t: &[u8]| t.iter().map(|v| u64::from((*v as i8).unsigned_abs())).sum::<u64>();
        let (kind, best) = tries.iter().enumerate().min_by_key(|(_, t)| cost(t)).expect("five");
        out.push(kind as u8);
        out.extend(best);
        above = line;
    }
    out
}

/// `keep_gray`: a page converted to grey keeps its shades, even if there are only a few.
/// `fine`: the original was black and white, it may be kept so in twice the resolution.
fn encode(img: &RgbImage, quality: u8, keep_gray: bool, fine: bool) -> Result<(Encoded, u32, u32), String> {
    let (w, h) = img.dimensions();
    let grayish = ocr::is_grayish(img);
    let bilevel = !keep_gray && ocr::is_bilevel(img);
    let pack = |ink: &[bool]| {
        let row = w.div_ceil(8) as usize;
        let mut raw = vec![0u8; row * h as usize];
        for (i, b) in ink.iter().enumerate() {
            if !*b {
                let (x, y) = (i as u32 % w, i as u32 / w);
                raw[y as usize * row + x as usize / 8] |= 0x80 >> (x % 8);
            }
        }
        OneBit::new(&raw, w, h)
    };
    // As black print: used unless a JPEG is smaller, as it can be with screened pictures.
    let mut print = None;
    if fine && !keep_gray && grayish {
        let g = imageops::grayscale(img);
        if g.as_raw().iter().any(|v| !matches!(v, 0 | 255)) {
            print = fine_print(&g).map(|(raw, w, h)| (OneBit::new(&raw, w, h), w, h));
        } else if !bilevel {
            // Never straightened: exactly the pixels of the original.
            print = Some((pack(&g.as_raw().iter().map(|v| *v == 0).collect::<Vec<_>>()), w, h));
        }
    }
    if bilevel && print.is_none() {
        // 1 bit per pixel (no JPEG shadows). Isolated pixels and bumps are removed.
        let mut ink: Vec<bool> = imageops::grayscale(img).as_raw().iter().map(|v| *v <= 127).collect();
        crate::cleanup::filter_pimples(&mut ink, w as usize, h as usize);
        return Ok((Encoded::Bilevel(pack(&ink)), w, h));
    }
    let gray = keep_gray || grayish;
    let mut data = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, quality.clamp(5, 100));
    if gray {
        let g = imageops::grayscale(img);
        enc.encode(g.as_raw(), w, h, image::ExtendedColorType::L8).map_err(|e| e.to_string())?;
    } else {
        enc.encode(img.as_raw(), w, h, image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())?;
    }
    let data = crate::jpeg::repack(data);
    match print {
        Some((bits, w, h)) if bits.data.len() <= data.len() => Ok((Encoded::Bilevel(bits), w, h)),
        _ => Ok((Encoded::Jpeg { data, gray }, w, h)),
    }
}

/// Creation date with offset for XMP, e.g. 2026-12-13T18:52:54+01:00, and the same instant
/// for the Info dictionary: PDF/A requires both to agree.
fn creation_date() -> (String, Date) {
    let now = chrono::Local::now();
    let off = now.offset().local_minus_utc();
    let date = Date::new(now.year().clamp(0, 9999) as u16)
        .month(now.month() as u8)
        .day(now.day() as u8)
        .hour(now.hour() as u8)
        .minute(now.minute() as u8)
        .second(now.second().min(59) as u8)
        .utc_offset_hour((off / 3600) as i8)
        .utc_offset_minute(((off.abs() % 3600) / 60) as u8);
    (now.format("%Y-%m-%dT%H:%M:%S%:z").to_string(), date)
}

const PRODUCER: &str = "OCR Hot Folder";

/// XMP with the PDF/A identification.
fn xmp(date: &str) -> String {
    format!(
        "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
<rdf:Description rdf:about=\"\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\" \
xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n\
<pdfaid:part>2</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance>\n\
<pdf:Producer>{PRODUCER}</pdf:Producer><xmp:CreatorTool>{PRODUCER}</xmp:CreatorTool>\n\
<xmp:CreateDate>{date}</xmp:CreateDate><xmp:ModifyDate>{date}</xmp:ModifyDate>\n\
</rdf:Description></rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>"
    )
}

/// Encode and write pages in one go (tests).
#[cfg(test)]
pub fn write_pdf(path: &std::path::Path, pages: &[PdfPage], o: &PdfOptions) -> Result<(), String> {
    let encoded = pages.iter().map(|p| Ok((encode_page(p.img, p.dpi, false, o)?, p.text))).collect::<Result<Vec<_>, String>>()?;
    std::fs::write(path, pdf(&encoded, o)?).map_err(|e| e.to_string())
}

/// Everything of a page that depends on its image, encoded for the PDF (see `encode_page`).
/// Holds the compressed picture only, a small fraction of the page image.
pub struct EncodedPage {
    pw: f32,
    ph: f32,
    k: f32,
    enc: Encoded,
    iw: u32,
    ih: u32,
    layers: Option<(OneBit, u32, u32, [f32; 3])>,
}

/// Clean up, reduce and compress a page image for a PDF with the options `o`. The text
/// layer is added when the PDF is written, so the image can be dropped right away.
///
/// `ink`: the original has only black and white, all shades come from straightening it.
pub fn encode_page(picture: &RgbImage, dpi: f32, ink: bool, o: &PdfOptions) -> Result<EncodedPage, String> {
    // Points per pixel. Page boxes stay within 3..14400 units (PDF/A, and readers' limits for all PDFs).
    let (short, long) = (picture.width().min(picture.height()).max(1) as f32, picture.width().max(picture.height()).max(1) as f32);
    let k = (72.0 / dpi.max(1.0)).max(3.0 / short).min(14400.0 / long);
    let (pw, ph) = (picture.width() as f32 * k, picture.height() as f32 * k);
    if o.size == PdfSize::Lossless {
        let grey;
        let raw = if o.grayscale {
            grey = grayscale(picture);
            grey.as_raw()
        } else {
            picture.as_raw()
        };
        let parts = if o.grayscale { 1 } else { 3 };
        // Which one is shorter depends on the paper: often the filters, not with flat areas.
        let [with, without] = [&predicted(raw, picture.width() as usize * parts, parts)[..], raw].map(|raw| miniz_oxide::deflate::compress_to_vec_zlib(raw, 6));
        let filtered = with.len() < without.len();
        let enc = Encoded::Lossless { data: if filtered { with } else { without }, gray: o.grayscale, filtered };
        return Ok(EncodedPage { pw, ph, k, enc, iw: picture.width(), ih: picture.height(), layers: None });
    }
    let (quality, cap_dpi) = picture_settings(o.size);
    let bilevel = ocr::is_bilevel(picture);
    let to_gray = o.grayscale && !bilevel;
    // Coloured pages keep their shades; grey ones are stored as without the option.
    let keep_gray = to_gray && !ocr::is_grayish(picture);
    // Nothing to clean on a page without shades, that would only cost it its hairlines.
    if ink && o.size == PdfSize::Balanced && !keep_gray && dpi <= cap_dpi * 1.05 {
        if let (enc @ Encoded::Bilevel(_), iw, ih) = encode(picture, quality, false, true)? {
            return Ok(EncodedPage { pw, ph, k, enc, iw, ih, layers: None });
        }
    }
    // Paper texture is filtered and the colour channels are aligned.
    let mut page = picture.clone();
    if !bilevel {
        if !ocr::is_grayish(&page) {
            crate::cleanup::align_color_components(&mut page);
        }
        crate::cleanup::filter_background_texture(&mut page);
    }
    // After the colour channels are aligned: fringes would become grey shadows.
    let mut plain = None;
    if to_gray {
        plain = (o.size == PdfSize::Small).then(|| image::DynamicImage::ImageLuma8(imageops::grayscale(&page)).to_rgb8());
        page = image::DynamicImage::ImageLuma8(grayscale(&page)).to_rgb8();
    }
    // What is text is decided by brightness alone, or the words on a marker would drown in it.
    let look = plain.as_ref().unwrap_or(&page);
    // Small: text as a sharp 1-bit layer over a strongly reduced background picture.
    let mut layers = None;
    let mut page_dpi = dpi;
    if o.size == PdfSize::Small && (keep_gray || !ocr::is_bilevel(look)) && !(crate::quality::photo(look) || crate::quality::patchy(look)) {
        let (background, background_dpi, mask, w, h, color) = mrc_layers(look, &page, dpi);
        (page, page_dpi, layers) = (background, background_dpi, Some((mask, w, h, color)));
    }
    if page_dpi > cap_dpi * 1.05 {
        let s = cap_dpi / page_dpi;
        page = imageops::resize(&page, ((page.width() as f32 * s) as u32).max(1), ((page.height() as f32 * s) as u32).max(1), imageops::FilterType::Triangle);
    }
    let (enc, iw, ih) = encode(&page, quality, keep_gray, ink && o.size == PdfSize::Balanced)?;
    Ok(EncodedPage { pw, ph, k, enc, iw, ih, layers })
}

/// A PDF of pages encoded with `encode_page` (with the same options) and their texts,
/// which become the invisible text layer. PDF/A never carries a password.
pub fn pdf(pages: &[(EncodedPage, Option<&PageText>)], o: &PdfOptions) -> Result<Vec<u8>, String> {
    let pdfa = o.archive;
    if pdfa && !o.password.is_empty() {
        return Err(tr!("PDF/A does not allow a password.", "PDF/A erlaubt kein Kennwort."));
    }
    let mut pdf = Pdf::new();
    let mut next = 1i32;
    let mut alloc = || {
        let r = Ref::new(next);
        next += 1;
        r
    };
    let catalog = alloc();
    let tree = alloc();
    let font = alloc();
    let info = alloc();
    let meta = alloc();
    let (cid_font, descriptor, program, cid_map, to_unicode, icc) = (alloc(), alloc(), alloc(), alloc(), alloc(), alloc());
    let mut text_font = TextFont::default();
    let mut kids = Vec::new();
    let mut objects: Vec<(Ref, Ref, Ref, Ref)> = Vec::new();
    for _ in pages {
        objects.push((alloc(), alloc(), alloc(), alloc()));
    }
    for (i, page) in pages.iter().enumerate() {
        let (page_id, img_id, content_id, mask_id) = objects[i];
        kids.push(page_id);
        let (ep, text) = (&page.0, page.1);
        let (pw, ph, k) = (ep.pw, ep.ph, ep.k);
        let (enc, iw, ih) = (&ep.enc, ep.iw, ep.ih);
        match enc {
            Encoded::Lossless { data, gray, filtered } => {
                let mut x = pdf.image_xobject(img_id, data);
                x.filter(Filter::FlateDecode);
                if *filtered {
                    x.decode_parms().predictor(Predictor::PngOptimum).colors(if *gray { 1 } else { 3 }).bits_per_component(8).columns(iw as i32);
                }
                x.width(iw as i32);
                x.height(ih as i32);
                if *gray {
                    x.color_space().device_gray();
                } else {
                    x.color_space().device_rgb();
                }
                x.bits_per_component(8);
                x.finish();
            }
            Encoded::Jpeg { data, gray } => {
                let mut x = pdf.image_xobject(img_id, data);
                x.filter(Filter::DctDecode);
                x.width(iw as i32);
                x.height(ih as i32);
                if *gray {
                    x.color_space().device_gray();
                } else {
                    x.color_space().device_rgb();
                }
                x.bits_per_component(8);
                x.finish();
            }
            Encoded::Bilevel(bits) => {
                let mut x = pdf.image_xobject(img_id, &bits.data);
                bits.describe(&mut x, iw, ih);
                x.color_space().device_gray();
                x.finish();
            }
        }
        if let Some((mask, mw, mh, _)) = &ep.layers {
            let mut x = pdf.image_xobject(mask_id, &mask.data);
            mask.describe(&mut x, *mw, *mh);
            x.image_mask(true);
            x.finish();
        }
        let mut c = Content::new();
        c.save_state();
        c.transform([pw, 0.0, 0.0, ph, 0.0, 0.0]);
        c.x_object(Name(b"Im0"));
        if let Some((_, _, _, color)) = &ep.layers {
            c.set_fill_rgb(color[0], color[1], color[2]);
            c.x_object(Name(b"Im1"));
        }
        c.restore_state();
        let mut page_has_text = false;
        if let Some(t) = text.filter(|t| t.lines.iter().any(|l| l.words.iter().any(|w| !w.text.trim().is_empty()))) {
            page_has_text = true;
            // One text object per line: text tools then see the line breaks.
            for l in &t.lines {
                c.begin_text();
                c.set_text_rendering_mode(TextRenderingMode::Invisible);
                if l.vertical != 0 {
                    write_margin_line(&mut c, &mut text_font, l, ph, k);
                    c.end_text();
                    continue;
                }
                let mut words: Vec<&ocr::Word> = l.words.iter().collect();
                words.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
                let (space, space_w) = text_font.encode(" ");
                for (i, w) in words.iter().enumerate() {
                    let next = words.get(i + 1);
                    let (glyphs, natural_w) = text_font.encode(&w.text);
                    if glyphs.is_empty() {
                        continue;
                    }
                    let hpt = (w.y1 - w.y0).max(1.0) * k;
                    let size = (hpt * 0.75).clamp(1.0, 300.0);
                    // The word ends before the next one starts (with a visible gap of at least
                    // a fifth of the font size), so text tools see two words, never one.
                    let x = w.x0 * k;
                    let mut x1 = w.x1 * k;
                    if let Some(n) = next {
                        x1 = x1.min(n.x0 * k - size * 0.2).max(x + size * 0.2);
                    }
                    let wpt = (x1 - x).max(1.0);
                    let natural = natural_w * size / 1000.0;
                    let tz = if natural > 0.0 { (wpt / natural * 100.0).clamp(5.0, 1000.0) } else { 100.0 };
                    let y = ph - w.y1 * k + hpt * 0.22;
                    c.set_font(Name(b"F1"), size);
                    c.set_horizontal_scaling(tz);
                    c.set_text_matrix([1.0, 0.0, 0.0, 1.0, x, y]);
                    c.show(Str(&glyphs));
                    // A real space character that fills exactly the gap to the next word.
                    if let Some(n) = next {
                        let gap = (n.x0 * k - x1).max(size * 0.2);
                        let space_pt = space_w * size / 1000.0;
                        c.set_horizontal_scaling((gap / space_pt * 100.0).clamp(1.0, 1000.0));
                        c.show(Str(&space));
                    }
                }
                c.end_text();
            }
        }
        pdf.stream(content_id, &miniz_oxide::deflate::compress_to_vec_zlib(&c.finish(), 7)).filter(Filter::FlateDecode);
        let mut p = pdf.page(page_id);
        p.media_box(Rect::new(0.0, 0.0, pw, ph));
        p.parent(tree);
        p.contents(content_id);
        {
            let mut res = p.resources();
            let mut xo = res.x_objects();
            xo.pair(Name(b"Im0"), img_id);
            if ep.layers.is_some() {
                xo.pair(Name(b"Im1"), mask_id);
            }
            xo.finish();
            if page_has_text {
                res.fonts().pair(Name(b"F1"), font);
            }
        }
        p.finish();
    }
    {
        let mut cat = pdf.catalog(catalog);
        cat.pages(tree);
        if pdfa {
            cat.metadata(meta);
            cat.output_intents()
                .push()
                .subtype(OutputIntentSubtype::PDFA)
                .output_condition_identifier(TextStr("sRGB IEC61966-2.1"))
                .info(TextStr("sRGB IEC61966-2.1"))
                .dest_output_profile(icc);
        }
    }
    pdf.pages(tree).kids(kids.iter().copied()).count(kids.len() as i32);
    if !text_font.chars.is_empty() {
        write_text_font(&mut pdf, &text_font, [font, cid_font, descriptor, program, cid_map, to_unicode]);
    }
    let (xmp_date, date) = creation_date();
    pdf.document_info(info).creator(TextStr(PRODUCER)).producer(TextStr(PRODUCER)).creation_date(date).modified_date(date);
    if pdfa {
        pdf.icc_profile(icc, &srgb_icc()).n(3);
        pdf.metadata(meta, xmp(&xmp_date).as_bytes()).finish();
    }
    // File identifier (required by PDF/A, harmless elsewhere).
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(|e| e.to_string())?;
    pdf.set_file_id((id.to_vec(), id.to_vec()));
    let bytes = pdf.finish();
    if o.password.is_empty() { Ok(bytes) } else { encrypt(bytes, &o.password) }
}

fn write_margin_line(c: &mut Content, font: &mut TextFont, line: &ocr::Line, ph: f32, k: f32) {
    for w in &line.words {
        let (glyphs, advance) = font.encode(&w.text);
        if glyphs.is_empty() || advance <= 0.0 { continue; }
        let across = (w.x1 - w.x0) * k;
        let size = (across * 0.75).clamp(1.0, 300.0);
        let length = (w.y1 - w.y0) * k;
        c.set_font(Name(b"F1"), size);
        c.set_horizontal_scaling((length * 100000.0 / (advance * size)).clamp(5.0, 1000.0));
        c.set_text_matrix(if line.vertical < 0 {
            [0., 1., -1., 0., w.x1 * k - across * 0.22, ph - w.y1 * k]
        } else {
            [0., -1., 1., 0., w.x0 * k + across * 0.22, ph - w.y0 * k]
        });
        c.show(Str(&glyphs));
    }
}

/// The text layer font: Type0 (Identity-H) over a CIDFontType2 with the embedded empty
/// TrueType program, exact widths, a CIDToGIDMap and a ToUnicode map for copying text.
fn write_text_font(pdf: &mut Pdf, f: &TextFont, [type0, cid_font, descriptor, program, cid_map, to_unicode]: [Ref; 6]) {
    let name = Name(TEXT_FONT_NAME);
    let info = SystemInfo { registry: Str(b"Adobe"), ordering: Str(b"Identity"), supplement: 0 };
    pdf.type0_font(type0).base_font(name).encoding_predefined(Name(b"Identity-H")).descendant_font(cid_font).to_unicode(to_unicode);
    {
        let mut cf = pdf.cid_font(cid_font);
        cf.subtype(CidFontType::Type2).base_font(name).system_info(info).font_descriptor(descriptor);
        cf.default_width(500.0);
        let widths: Vec<f32> = f.gids.iter().map(|g| f.advances[*g as usize - 1] as f32).collect();
        cf.widths().consecutive(1, widths);
        cf.cid_to_gid_map_stream(cid_map);
    }
    pdf.font_descriptor(descriptor)
        .name(name)
        .flags(FontFlags::SYMBOLIC)
        .bbox(Rect::new(50.0, 0.0, 450.0, 700.0))
        .italic_angle(0.0)
        .ascent(ASCENT as f32)
        .descent(DESCENT as f32)
        .cap_height(700.0)
        .stem_v(80.0)
        .font_file2(program);
    let ttf = f.program();
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&ttf, 7);
    let mut s = pdf.stream(program, &packed);
    s.filter(Filter::FlateDecode);
    s.pair(Name(b"Length1"), ttf.len() as i32);
    s.finish();
    let map = miniz_oxide::deflate::compress_to_vec_zlib(&f.cid_to_gid(), 7);
    pdf.stream(cid_map, &map).filter(Filter::FlateDecode);
    let mut cmap = UnicodeCmap::new(Name(b"OCRInvisible-UTF16"), info);
    for (i, c) in f.chars.iter().enumerate() {
        let cid = i as u16 + 1;
        // Ligatures copy as their letters.
        match c {
            '\u{FB00}' => cmap.pair_with_multiple(cid, ['f', 'f']),
            '\u{FB01}' => cmap.pair_with_multiple(cid, ['f', 'i']),
            '\u{FB02}' => cmap.pair_with_multiple(cid, ['f', 'l']),
            _ => cmap.pair(cid, *c),
        }
    }
    let data = cmap.finish();
    pdf.stream(to_unicode, &data);
}

/// What a dark pixel may not become part of the text mask for: it has a colour of its own,
/// or it lies in a picture (more than half of a block is dark, in many shades), or beside
/// one. A black bar with white letters is no picture.
fn picture_parts(img: &RgbImage, g: &image::GrayImage, dpi: f32, thr: u8) -> Vec<bool> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let side = (dpi * 0.12).max(8.0) as usize;
    let (nx, ny) = (w.div_ceil(side), h.div_ceil(side));
    let mut dark = vec![0.0f32; nx * ny];
    let mut stack = Vec::new();
    for b in 0..nx * ny {
        let (x0, y0) = (b % nx * side, b / nx * side);
        let (x1, y1) = ((x0 + side).min(w), (y0 + side).min(h));
        let mut shades: Vec<u8> = (y0..y1).flat_map(|y| &g.as_raw()[y * w + x0..y * w + x1]).copied().filter(|v| *v < thr).collect();
        dark[b] = shades.len() as f32 / ((x1 - x0) * (y1 - y0)) as f32;
        if dark[b] > 0.5 {
            shades.sort_unstable();
            let middle = shades[shades.len() / 2];
            if shades.iter().filter(|v| v.abs_diff(middle) > 15).count() * 5 > shades.len() * 2 {
                stack.push(b);
            }
        }
    }
    let mut picture = vec![false; nx * ny];
    stack.iter().for_each(|b| picture[*b] = true);
    while let Some(b) = stack.pop() {
        let (x, y) = (b % nx, b / nx);
        for c in (y.saturating_sub(1)..(y + 2).min(ny)).flat_map(|y| (x.saturating_sub(1)..(x + 2).min(nx)).map(move |x| y * nx + x)) {
            if !picture[c] && dark[c] > 0.15 {
                picture[c] = true;
                stack.push(c);
            }
        }
    }
    img.pixels()
        .enumerate()
        .map(|(i, p)| picture[i / w / side * nx + i % w / side] || p.0.iter().max().unwrap() - p.0.iter().min().unwrap() > 60)
        .collect()
}

/// Split a page into a reduced background (text removed) with its resolution, and a 1-bit
/// text mask (at most 300 dpi) with the mean text colour. Pictures and coloured print stay
/// in the background. `img` decides what is text, `shown` (as large) is what gets saved.
fn mrc_layers(img: &RgbImage, shown: &RgbImage, dpi: f32) -> (RgbImage, f32, OneBit, u32, u32, [f32; 3]) {
    let mut g = imageops::grayscale(img);
    let thr = ocr::otsu(&g).saturating_add(1).min(160);
    let mut kept = 0;
    let picture = picture_parts(img, &g, dpi, thr);
    for (v, _) in g.pixels_mut().zip(picture).filter(|(v, picture)| *picture && v.0[0] < thr) {
        v.0[0] = 255;
        kept += 1;
    }
    // Mask at no more than 300 dpi.
    let s = (300.0 / dpi).min(1.0);
    let (mw, mh) = (((img.width() as f32 * s) as u32).max(1), ((img.height() as f32 * s) as u32).max(1));
    let gm = if s < 1.0 { imageops::resize(&g, mw, mh, imageops::FilterType::Triangle) } else { g.clone() };
    // Text mask without isolated pixels and bumps.
    let mut ink: Vec<bool> = gm.pixels().map(|p| p.0[0] < thr).collect();
    crate::cleanup::filter_pimples(&mut ink, mw as usize, mh as usize);
    let row = mw.div_ceil(8) as usize;
    let mut raw = vec![0xFFu8; row * mh as usize];
    for (i, b) in ink.iter().enumerate() {
        if *b {
            let (x, y) = (i as u32 % mw, i as u32 / mw);
            raw[y as usize * row + x as usize / 8] &= !(0x80 >> (x % 8));
        }
    }
    // Background: text pixels painted with the paper colour, then reduced to 100 dpi.
    let mut bg = shown.clone();
    let (mut sum, mut n) = ([0f64; 3], 0f64);
    for (x, y, p) in g.enumerate_pixels() {
        if p.0[0] < thr {
            let c = shown.get_pixel(x, y).0;
            for k in 0..3 {
                sum[k] += c[k] as f64;
            }
            n += 1.0;
            bg.put_pixel(x, y, image::Rgb([250, 250, 250]));
        }
    }
    let color = if n > 0.0 { [(sum[0] / n / 255.0) as f32, (sum[1] / n / 255.0) as f32, (sum[2] / n / 255.0) as f32] } else { [0.0; 3] };
    let bg_dpi = if kept as f32 > 0.0005 * g.as_raw().len() as f32 { 150.0 } else { 100.0 };
    let b = bg_dpi / dpi;
    let bg = imageops::resize(&bg, ((bg.width() as f32 * b) as u32).max(1), ((bg.height() as f32 * b) as u32).max(1), imageops::FilterType::Triangle);
    (bg, bg_dpi, OneBit::new(&raw, mw, mh), mw, mh, color)
}

/// AES-256 (PDF 2.0 standard security handler): the password opens the file, and whoever
/// has it may do everything with it.
pub fn encrypt(bytes: Vec<u8>, password: &str) -> Result<Vec<u8>, String> {
    use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
    use lopdf::{EncryptionState, EncryptionVersion, Permissions};
    use std::collections::BTreeMap;
    use std::sync::Arc;
    let failed = |e: String| tr!("Encryption: {e}", "Verschlüsselung: {e}");
    let mut doc = lopdf::Document::load_mem(&bytes).map_err(|e| e.to_string())?;
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| e.to_string())?;
    let filters: BTreeMap<Vec<u8>, Arc<dyn CryptFilter>> = BTreeMap::from([(b"StdCF".to_vec(), Arc::new(Aes256CryptFilter) as Arc<dyn CryptFilter>)]);
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: filters,
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: password,
        user_password: password,
        permissions: Permissions::all(),
    })
    .map_err(|e| failed(e.to_string()))?;
    doc.encrypt(&state).map_err(|e| failed(e.to_string()))?;
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::{Line, Word};

    fn sized(size: PdfSize) -> PdfOptions {
        PdfOptions { size, ..Default::default() }
    }

    #[test]
    fn coloured_print_stays_readable_in_grey() {
        let grey = |c: [u8; 3]| grayscale(&RgbImage::from_pixel(1, 1, image::Rgb(c))).get_pixel(0, 0)[0];
        for v in [0, 90, 255] {
            assert_eq!(grey([v; 3]), v);
        }
        assert_eq!(grey([250, 248, 240]), 248, "paper stays as bright as it is");
        assert!(grey([120, 210, 240]) < 160, "light blue letters");
        assert!(grey([255, 240, 90]) > 220, "yellow marker");
        assert!(grey([40, 55, 140]) < 60 && grey([200, 40, 40]) < 90);
    }

    /// In a small grey PDF the words on a highlighter mark stay apart from the mark.
    #[test]
    fn marked_words_do_not_drown_in_the_mark() {
        for mark in [[110, 200, 235], [110, 230, 110], [250, 130, 180]] {
            let page = RgbImage::from_fn(1200, 1600, |x, y| {
                let letter = (100..1100).contains(&x) && (100..1500).contains(&y) && y % 50 < 26 && x % 14 < 4;
                image::Rgb(if letter { [25; 3] } else if (300..340).contains(&y) && (200..700).contains(&x) { mark } else { [255; 3] })
            });
            let e = encode_page(&page, 300., false, &PdfOptions { grayscale: true, ..sized(PdfSize::Small) }).unwrap();
            let (mask, w, h, _) = e.layers.unwrap();
            assert_eq!((w, h), (1200, 1600));
            let raw = unpacked(&mask, w, h);
            let text = |x: u32, y: u32| raw[(y * w.div_ceil(8) + x / 8) as usize] & (0x80 >> (x % 8)) == 0;
            let dark = (302..324).flat_map(|y| (210..690).map(move |x| (x, y))).filter(|(x, y)| text(*x, *y)).count();
            assert!((22 * 480 / 5..22 * 480 / 2).contains(&dark), "{mark:?}: {dark}");
        }
    }

    fn black_and_white(img: &RgbImage) -> RgbImage {
        RgbImage::from_fn(img.width(), img.height(), |x, y| image::Rgb([if img.get_pixel(x, y).0[1] < 128 { 0 } else { 255 }; 3]))
    }

    #[test]
    fn lossless_keeps_every_rgb_sample() {
        let pic = RgbImage::from_fn(60, 120, |x, y| image::Rgb([x as u8, y as u8, 217]));
        let o = sized(PdfSize::Lossless);
        let page = encode_page(&pic, 600., false, &o).unwrap();
        assert_eq!((page.iw, page.ih), pic.dimensions());
        let Encoded::Lossless { data, gray: false, filtered: true } = page.enc else { panic!("expected RGB Flate") };
        assert!(data.len() < 60 * 120);
        drop(data);
        let e = encode_page(&pic, 72., false, &o).unwrap();
        assert!(shown(e, 72.) == pic, "as a PDF reader sees it");
    }

    fn unpacked(b: &OneBit, w: u32, h: u32) -> Vec<u8> {
        if !b.fax {
            return miniz_oxide::inflate::decompress_to_vec_zlib(&b.data).unwrap();
        }
        let row = w.div_ceil(8) as usize;
        let mut raw = vec![0xFF; row * h as usize];
        let mut y = 0;
        fax::decoder::decode_g4(b.data.iter().copied(), w as u16, Some(h as u16), |t| {
            for (x, _) in fax::decoder::pels(t, w as u16).enumerate().filter(|(_, c)| *c == fax::Color::Black) {
                raw[y * row + x / 8] &= !(0x80 >> (x % 8));
            }
            y += 1;
        })
        .unwrap();
        raw
    }

    /// A page as another program (hayro) shows it.
    fn shown(e: EncodedPage, dpi: f32) -> RgbImage {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ocr-hotfolder-test-shown-{n}-{}.pdf", std::process::id()));
        std::fs::write(&path, pdf(&[(e, None)], &PdfOptions::default()).unwrap()).unwrap();
        let mut page = None;
        crate::pdfin::PdfFile::open(&path, false).unwrap().each_page(dpi, |_, img, _| page.replace(img).is_none()).unwrap();
        std::fs::remove_file(&path).unwrap();
        page.unwrap()
    }

    /// Something like letters, no two alike: strokes in cells of 60 x 100.
    fn letters(x: u32, y: u32) -> bool {
        let (cx, cy) = (x % 60, y % 100);
        let h = (x / 60).wrapping_mul(2_654_435_761) ^ (y / 100).wrapping_mul(1_640_531_527);
        let bit = |n: u32| h >> n & 1 == 1;
        let slope = (cx + (h >> 8 & 31)).abs_diff(cy * (1 + (h >> 13 & 1))) < 6;
        cy < 50 && cx < 44 && (bit(20) && cx < 10 || bit(21) && cy < 9 || bit(22) && (cx > 34) || bit(23) && (20..28).contains(&cy) || slope)
    }

    #[test]
    fn one_bit_pages_keep_every_pixel() {
        let mut seed = 3u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 24
        };
        for (w, h) in [(9, 9), (64, 50), (333, 217), (1201, 700)] {
            for kind in 0..4 {
                let img = RgbImage::from_fn(w, h, |x, y| {
                    let black = match kind {
                        0 => letters(x, y),
                        1 => noise() < 20,
                        // Starts and ends with black; long black stretches.
                        2 => x < 3 || x + 2 >= w || y % 9 == 0,
                        _ => (x + y) % 2 == 0,
                    };
                    image::Rgb([if black { 0 } else { 255 }; 3])
                });
                let mut raw = vec![0xFFu8; (w.div_ceil(8) * h) as usize];
                img.enumerate_pixels().filter(|p| p.2.0[0] == 0).for_each(|(x, y, _)| raw[(y * w.div_ceil(8) + x / 8) as usize] &= !(0x80 >> (x % 8)));
                let bits = OneBit::new(&raw, w, h);
                assert!(kind != 0 || w < 300 || bits.fax, "print is fax compressed");
                assert!(unpacked(&bits, w, h) == raw, "{w}x{h} {kind}");
                let e = EncodedPage { pw: w as f32, ph: h as f32, k: 1., enc: Encoded::Bilevel(bits), iw: w, ih: h, layers: None };
                assert!(shown(e, 72.) == img, "{w}x{h} {kind}: as a PDF reader sees it");
            }
        }
    }

    /// Print with soft edges, as after straightening a page.
    fn soft_print() -> RgbImage {
        let sharp = RgbImage::from_fn(2400, 3200, |x, y| {
            let ink = (200..2200).contains(&x) && (200..3000).contains(&y) && letters(x, y);
            image::Rgb([if ink { 0 } else { 255 }; 3])
        });
        imageops::resize(&sharp, 1200, 1600, imageops::FilterType::Triangle)
    }

    #[test]
    fn soft_black_print_becomes_a_fine_one_bit_page() {
        let page = soft_print();
        let grey = encode_page(&page, 150., false, &PdfOptions::default()).unwrap();
        assert!(matches!(grey.enc, Encoded::Jpeg { .. }), "a scan in shades of grey keeps them");
        let e = encode_page(&page, 150., true, &PdfOptions::default()).unwrap();
        assert_eq!((e.iw, e.ih), (2400, 3200));
        assert!((e.pw - 576.).abs() < 0.01 && (e.ph - 768.).abs() < 0.01, "same sheet");
        let Encoded::Bilevel(bits) = &e.enc else { panic!("still a JPEG") };
        assert!(bits.fax);
        let raw = unpacked(bits, e.iw, e.ih);
        // Seen from the old resolution the edges are where they were, much closer than with
        // one bit per pixel in the old resolution.
        let (mut off, mut plain) = (0f32, 0f32);
        for (x, y, p) in page.enumerate_pixels() {
            let white = (0..4).filter(|i| { let (x, y) = (2 * x + i % 2, 2 * y + i / 2); raw[(y * 300 + x / 8) as usize] & (0x80 >> (x % 8)) != 0 }).count();
            let v = f32::from(p.0[0]);
            off += (white as f32 * 63.75 - v).powi(2);
            plain += v.min(255. - v).powi(2);
        }
        assert!(off < plain / 2.5, "{off} {plain}");
    }

    #[test]
    fn a_page_of_black_and_white_pixels_is_kept_exactly() {
        // Too much black for a page of print.
        let page = RgbImage::from_fn(801, 900, |x, y| image::Rgb([if letters(x, y) != ((x / 200 + y / 200) % 2 == 0) { 0 } else { 255 }; 3]));
        assert!(!ocr::is_bilevel(&page));
        let e = encode_page(&page, 72., true, &PdfOptions::default()).unwrap();
        assert!(matches!(e.enc, Encoded::Bilevel(_)));
        assert!(shown(e, 72.) == page);
        // Noise is smaller as a JPEG, of whatever quality.
        let noise = RgbImage::from_fn(800, 800, |x, y| image::Rgb([if (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(1_640_531_527)).wrapping_mul(0x9E37_79B1) >> 31 == 0 { 0 } else { 255 }; 3]));
        let e = encode_page(&noise, 300., true, &PdfOptions::default()).unwrap();
        let size = match &e.enc { Encoded::Bilevel(b) => b.data.len(), Encoded::Jpeg { data, .. } => data.len(), _ => panic!() };
        assert!(size <= 100 * 800 + 200, "{size}");
    }

    /// Reduced scans turn hairlines and dots into pale grey, which must not become white.
    #[test]
    fn hairlines_are_drawn_again() {
        let plain = soft_print();
        for shade in [100, 118, 127, 128, 160, 191, 220] {
            for ink in [true, false] {
                let dot = |x: u32, y: u32| (100..1100).contains(&x) && (y == 1560 || y == 1570 && x % 4 == 0) || x == 90 && (1300..1590).contains(&y);
                let mut page = plain.clone();
                for (x, y, c) in page.enumerate_pixels_mut() {
                    if !ink && (1540..1595).contains(&y) || !ink && x < 100 && y > 1200 {
                        c.0 = [0; 3];
                    }
                    if dot(x, y) {
                        c.0 = [if ink { shade } else { 255 - shade }; 3];
                    }
                }
                let e = encode_page(&page, 150., true, &PdfOptions::default()).unwrap();
                let Encoded::Bilevel(bits) = &e.enc else { panic!("{shade} {ink}: still a JPEG") };
                let raw = unpacked(bits, e.iw, e.ih);
                let mut drawn = [0u32; 2];
                for (x, y, _) in page.enumerate_pixels().filter(|(x, y, _)| dot(*x, *y) && (*x == 90) != (*y == 1560)) {
                    let n = (0..4).filter(|i| { let (x, y) = (2 * x + i % 2, 2 * y + i / 2); (raw[(y * 300 + x / 8) as usize] & (0x80 >> (x % 8)) == 0) == ink }).count() as u32;
                    assert!(n > 0, "{shade} {ink}: gone at {x} {y}");
                    drawn[(x == 90) as usize] += n;
                }
                // As heavy as before, by at most half a quarter of a pixel. Darker ones never vanish.
                let heavy = drawn[1] as f32 / 290. / 4.;
                assert!(shade < 108 || (heavy - (255 - shade) as f32 / 255.).abs() < 0.14, "{shade} {ink}: {heavy}");
            }
        }
    }

    /// Thin strokes right beside thick ones, as in small print with serifs and double rules.
    #[test]
    fn thin_strokes_beside_thick_ones_are_kept() {
        let mut page = soft_print();
        for (x, y, c) in page.enumerate_pixels_mut().filter(|(x, y, _)| (100..1100).contains(x) && (1550..1580).contains(y)) {
            let ink = match y {
                1555..=1557 => 0,
                1558 => 191,
                1559 => 159,
                // A row of "H": stems with a thin bar between them
                1565..=1575 if x % 8 < 2 => 0,
                1570 if x % 16 < 8 => 159,
                _ => 255,
            };
            c.0 = [ink; 3];
        }
        let e = encode_page(&page, 150., true, &PdfOptions::default()).unwrap();
        let Encoded::Bilevel(bits) = &e.enc else { panic!("still a JPEG") };
        let raw = unpacked(bits, e.iw, e.ih);
        let ink = |x: u32, y: u32| raw[(y * 300 + x / 8) as usize] & (0x80 >> (x % 8)) == 0;
        for x in 220..2180 {
            assert!(ink(x, 3118) != ink(x, 3119), "one unbroken row beside the rule, at {x}");
            assert!((3114..3118).any(|y| !ink(x, y)), "apart from the rule, at {x}");
            if x / 2 % 16 < 8 {
                let x = x / 2 * 2;
                assert!((0..4).any(|i| ink(x + i % 2, 3140 + i / 2)), "the bar of the H at {x}");
            }
        }
    }

    #[test]
    fn what_one_bit_would_lose_stays_a_picture() {
        let picture = |page: &RgbImage, what: &str| {
            let e = encode_page(page, 150., true, &PdfOptions::default()).unwrap();
            assert!(matches!(e.enc, Encoded::Jpeg { .. }), "{what}");
        };
        let changed = |f: &dyn Fn(u32, u32, u8) -> [u8; 3]| {
            let mut p = soft_print();
            p.enumerate_pixels_mut().for_each(|(x, y, c)| c.0 = f(x, y, c.0[0]));
            p
        };
        picture(&changed(&|x, y, v| [if x < 300 && y < 80 { 215 } else { v }; 3]), "a grey box");
        picture(&changed(&|_, _, v| [v.max(90); 3]), "grey print");
        picture(&changed(&|x, y, v| if x < 300 && y < 80 { [200, 40, 40] } else { [v; 3] }), "a red stamp");
        picture(&changed(&|x, y, v| [if x < 160 && y < 80 { 40 + x as u8 } else { v }; 3]), "a small photo");
    }

    #[test]
    fn grayscale_pages_have_no_colour_but_keep_their_shades() {
        // A sparse page: black text and a small coloured mark on white paper.
        let page = RgbImage::from_fn(800, 1100, |x, y| {
            image::Rgb(if (300..320).contains(&y) && (x / 6) % 3 == 0 && x < 400 {
                [10, 10, 10]
            } else if x > 740 && y < 40 {
                [230, 60, 50]
            } else {
                [255, 255, 255]
            })
        });
        let bw = black_and_white(&page);
        for size in [PdfSize::Lossless, PdfSize::Balanced, PdfSize::Small] {
            let o = PdfOptions { grayscale: true, ..sized(size) };
            let e = encode_page(&page, 150., false, &o).unwrap();
            let shades = match &e.enc {
                Encoded::Lossless { gray: true, .. } => {
                    let e = encode_page(&page, 72., false, &o).unwrap();
                    shown(e, 72.).pixels().map(|p| p.0[0]).collect()
                }
                Encoded::Jpeg { data, gray: true } => {
                    let i = image::load_from_memory(data).unwrap();
                    assert!(matches!(i, image::DynamicImage::ImageLuma8(_)), "{size:?}");
                    i.to_luma8().into_raw()
                }
                _ => panic!("{size:?}: not grey"),
            };
            assert_eq!(shades.len(), (e.iw * e.ih) as usize, "{size:?}");
            // The mark becomes a middle grey, neither white nor black (with MRC a dark mark
            // belongs to the text layer).
            assert!(e.layers.is_some() || shades.iter().any(|v| (70..160).contains(v)), "{size:?}: the mark is lost");
            if let Some((_, _, _, [r, g, b])) = e.layers {
                assert!(r == g && g == b, "{size:?}: coloured text");
            }
            // Black-and-white pages stay the small one-bit pictures.
            if size != PdfSize::Lossless {
                assert!(matches!(encode_page(&bw, 150., false, &o).unwrap().enc, Encoded::Bilevel(_)), "{size:?}");
            }
        }
        let e = encode_page(&page, 150., false, &PdfOptions::default()).unwrap();
        assert!(matches!(e.enc, Encoded::Jpeg { .. } | Encoded::Bilevel(_)));
    }

    fn word(text: &str, x0: f32, y0: f32) -> Word {
        Word { text: text.into(), x0, y0, x1: x0 + 30.0 * text.chars().count() as f32, y1: y0 + 40.0, conf: 1.0, bold: false, check_number: false, foreign: false, evidence: Vec::new() }
    }

    fn page_text(lines: &[&[&str]]) -> PageText {
        let mut t = PageText { width: 1700, height: 2200, ..Default::default() };
        for (n, l) in lines.iter().enumerate() {
            let y = 100.0 + n as f32 * 80.0;
            let mut x = 100.0;
            let mut words = Vec::new();
            for w in l.iter() {
                let wd = word(w, x, y);
                x = wd.x1 + 25.0;
                words.push(wd);
            }
            t.lines.push(Line { words, x0: 100.0, y0: y, x1: x, y1: y + 40.0, ..Default::default() });
        }
        t
    }

    fn write(name: &str, o: &PdfOptions, text: &PageText) -> (std::path::PathBuf, Vec<u8>) {
        let img = RgbImage::from_pixel(1700, 2200, image::Rgb([255, 255, 255]));
        let path = std::env::temp_dir().join(format!("ocr-hotfolder-test-{name}-{}.pdf", std::process::id()));
        write_pdf(&path, &[PdfPage { img: &img, dpi: 200.0, text: Some(text) }], o).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        (path, bytes)
    }

    #[test]
    fn text_layer_keeps_every_character() {
        let t = page_text(&[&["Zażółć", "gęślą", "jaźń"], &["Ωμέγα", "\u{1d462}x", "Šťastný", "€5", "\u{fb01}x"]]);
        let (path, bytes) = write("unicode", &PdfOptions::default(), &t);
        let doc = lopdf::Document::load_mem(&bytes).unwrap();
        let text = doc.extract_text(&[1]).unwrap();
        for w in ["Zażółć gęślą jaźń", "Ωμέγα \u{1d462}x Šťastný €5 fix"] {
            assert!(text.contains(w), "{w:?} missing in {text:?}");
        }
        assert!(!text.contains('?'));
        // The app's own reader sees the same text, but knows it as the layer of a scan.
        assert!(lopdf::Document::load(&path).unwrap().extract_text(&[1]).unwrap().contains("gęślą"));
        assert!(crate::pdfin::PdfFile::open(&path, true).unwrap().digital().is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn widths_in_pdf_match_the_font_program() {
        let mut f = TextFont::default();
        let (bytes, w) = f.encode("Wörter ﬁ ł");
        assert_eq!(bytes.len(), 2 * 10);
        assert_eq!(w, [944, 556, 333, 278, 556, 333, 278, 556, 278, 556].iter().sum::<u16>() as f32);
        let ttf = f.program();
        assert_eq!(ttf_checksum(&ttf), 0xB1B0_AFBA, "head.checkSumAdjustment makes the font sum to the magic value");
        assert_eq!(f.cid_to_gid().len(), 2 * (f.chars.len() + 1));
    }

    #[test]
    fn archive_files_carry_what_pdfa_requires() {
        let o = PdfOptions { archive: true, ..PdfOptions::default() };
        let (path, bytes) = write("pdfa", &o, &page_text(&[&["Prüfung"]]));
        let raw = String::from_utf8_lossy(&bytes);
        assert!(raw.contains("/GTS_PDFA1") && raw.contains("/DestOutputProfile"));
        assert!(raw.contains("/ID [") && !raw.contains("/Encrypt"));
        assert!(raw.contains("<pdfaid:part>2</pdfaid:part>"));
        assert!(raw.contains("/FontFile2") && raw.contains("/ToUnicode") && raw.contains("/CIDToGIDMap"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn password_opens_the_file_and_excludes_pdfa() {
        let o = PdfOptions { password: "open".into(), ..PdfOptions::default() };
        let (path, bytes) = write("enc", &o, &page_text(&[&["Prüfung"]]));
        assert!(String::from_utf8_lossy(&bytes).contains("/Encrypt"));
        assert!(!lopdf::Document::load_mem(&bytes).and_then(|d| d.extract_text(&[1])).unwrap_or_default().contains("Prüfung"));
        assert!(lopdf::Document::load_with_password(&path, "wrong").is_err());
        let doc = lopdf::Document::load_with_password(&path, "open").unwrap();
        assert!(doc.extract_text(&[1]).unwrap().contains("Prüfung"));
        let img = RgbImage::from_pixel(10, 10, image::Rgb([255, 255, 255]));
        assert!(write_pdf(&path, &[PdfPage { img: &img, dpi: 100.0, text: None }], &PdfOptions { archive: true, ..o }).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn tiny_scans_still_get_a_valid_page_size() {
        let img = RgbImage::from_pixel(10, 4, image::Rgb([255, 255, 255]));
        let page = [PdfPage { img: &img, dpi: 300.0, text: None }];
        let path = std::env::temp_dir().join(format!("ocr-hotfolder-test-tiny-{}.pdf", std::process::id()));
        write_pdf(&path, &page, &PdfOptions { archive: true, ..PdfOptions::default() }).unwrap();
        let doc = lopdf::Document::load(&path).unwrap();
        let (_, pid) = doc.get_pages().into_iter().next().unwrap();
        let mb = doc.get_object(pid).unwrap().as_dict().unwrap().get(b"MediaBox").unwrap().as_array().unwrap().clone();
        let (w, h) = (mb[2].as_float().unwrap(), mb[3].as_float().unwrap());
        assert!(w >= 3.0 && h >= 3.0 && (w / h - 2.5).abs() < 0.01, "{w} x {h}");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn output_profile() {
        let icc = srgb_icc();
        assert_eq!(icc.len(), 2540);
        assert_eq!(u32::from_be_bytes([icc[0], icc[1], icc[2], icc[3]]), 2540);
        assert_eq!(&icc[12..24], b"mntrRGB XYZ ");
        assert_eq!(&icc[36..40], b"acsp");
    }
}
