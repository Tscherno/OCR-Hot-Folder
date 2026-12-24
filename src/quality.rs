//! Quality mode. Geometry is measured before enlarging the page. A scan is
//! never replaced by a synthetic reconstruction of the recognised characters.
use crate::ocr::{self, Line, PageText};
mod print;
pub use print::{record_readings, resolve_print, Reading};
use image::{imageops, Rgb, RgbImage};

/// Check the JPEG stream without loading a second large copy. A thumbnail
/// inside APP1 is not evidence that the actual image is complete.
pub fn jpeg_complete(path: &std::path::Path) -> std::io::Result<bool> {
    has_jpeg_end(std::io::BufReader::new(std::fs::File::open(path)?))
}
fn has_jpeg_end(mut r: impl std::io::Read + std::io::Seek) -> std::io::Result<bool> {
    use std::io::SeekFrom;
    let mut pair = [0u8; 2];
    r.read_exact(&mut pair)?;
    if pair != [0xff, 0xd8] {
        return Ok(false);
    }
    let mut scan = false;
    let mut previous = false;
    let mut buf = [0u8; 32768];
    loop {
        if !scan {
            if r.read_exact(&mut pair).is_err() {
                return Ok(false);
            }
            if pair[0] != 255 {
                return Ok(false);
            }
            while pair[1] == 255 {
                r.read_exact(&mut pair[1..])?;
            }
            if pair[1] == 0xd9 {
                return Ok(false);
            }
            if pair[1] == 1 || (0xd0..=0xd7).contains(&pair[1]) {
                continue;
            }
            scan = pair[1] == 0xda;
            r.read_exact(&mut pair)?;
            let n = u16::from_be_bytes(pair);
            if n < 2 {
                return Ok(false);
            }
            r.seek(SeekFrom::Current(i64::from(n) - 2))?;
            continue;
        }
        let n = r.read(&mut buf)?;
        if n == 0 {
            return Ok(false);
        }
        if previous && buf[0] == 0xd9 || buf[..n].windows(2).any(|p| p == [255, 0xd9]) {
            return Ok(true);
        }
        previous = buf[n - 1] == 255;
    }
}

/// Broad, translucent vertical scanner bands. Require several distinct
/// troughs and a consistent profile from leading to trailing paper edge.
/// Never interpolate across ink or touch coloured pixels.
pub fn repair_bands(img: &mut RgbImage, sensitivity: u8) -> usize {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 350 || h < 400 {
        return 0;
    }
    let mut profile = vec![255u8; w];
    for (x, value) in profile.iter_mut().enumerate() {
        let mut parts = [0u8; 5];
        for (i, tone) in parts.iter_mut().enumerate() {
            let mut rows = [0u8; 35];
            for (j, v) in rows.iter_mut().enumerate() {
                let y = (i * 35 + j) * h / 175;
                let [r, g, b] = img.get_pixel(x as u32, y as u32).0;
                *v = r.max(g).max(b);
            }
            *tone = *rows.select_nth_unstable(23).1;
        }
        parts.sort_unstable();
        if parts[4] - parts[0] <= 20 && parts[2] >= 165 {
            *value = parts[2];
        }
    }
    let mut count = 0;
    let mut end = 0;
    while end < w {
        if profile[end] > 250 {
            end += 1;
            continue;
        }
        let start = end;
        while end < w && profile[end] <= 250 {
            end += 1;
        }
        if start < 5 || end + 5 > w || !(10..=w / 22).contains(&(end - start)) {
            continue;
        }
        if profile[start - 5..start].iter().chain(&profile[end..end + 5]).any(|&v| v < 249) {
            continue;
        }
        // Require the same shading right at both feed edges too. A
        // shaded column inside an almost full-page table must survive.
        let matches_edge = |y: usize| {
            let mut matching = 0;
            for (dx, &tone) in profile[start..end].iter().enumerate() {
                let hits = (0..8)
                    .filter(|i| {
                        let p = img.get_pixel((start + dx) as u32, (y + i * (h / 400)) as u32);
                        p.0.iter().all(|&c| c.abs_diff(tone) <= 14)
                    })
                    .count();
                if hits >= 5 {
                    matching += 1;
                }
            }
            matching
        };
        let (top, bottom) = (matches_edge(0), matches_edge(h - 8 * (h / 400)));
        if top.min(bottom) * 3 < (end - start) * 2 || (top + bottom) * 2 < (end - start) * 3 {
            continue;
        }
        let mut valleys = 0;
        let mut low = 255u8;
        let mut inside = false;
        for &v in &profile[start..end] {
            if !inside && v < 232 + sensitivity / 10 {
                inside = true;
                valleys += 1;
                low = v;
            }
            low = low.min(v);
            if inside && v >= low.saturating_add(12) {
                inside = false;
                low = 255;
            }
        }
        if valleys < 2 || !profile[start..end].iter().any(|&v| v < 225) {
            continue;
        }
        for row in img.rows_mut() {
            for (p, &tone) in row.skip(start).zip(&profile[start..end]) {
                let [r, g, b] = p.0;
                let v = r.min(g).min(b);
                if v < 100 || r.max(g).max(b) - v > 16 {
                    continue;
                }
                let boost = (255 - tone) as u32 * (v - 100) as u32 / (tone - 100) as u32;
                for c in &mut p.0 {
                    *c = c.saturating_add(boost.min(255) as u8);
                }
            }
        }
        count += 1;
    }
    count
}

pub fn plausible_text(s: &str) -> bool {
    let mut bad = 0;
    let mut letters = 0;
    let mut same = 0;
    let mut prev = ' ';
    let mut count = 0;
    for c in s.chars().filter(|c| !c.is_whitespace()) {
        count += 1;
        if c.is_alphanumeric() {
            letters += 1;
        }
        if c == '\u{fffd}' || c.is_control() || matches!(c, '\u{e000}'..='\u{f8ff}') {
            bad += 1;
        }
        if c == prev && c.is_alphabetic() {
            same += 1;
            if same > 6 {
                bad += 1;
            }
        } else {
            same = 0;
        }
        prev = c;
    }
    let tokens = s.split_whitespace().count();
    let singles = s.split_whitespace().filter(|w| w.chars().count() == 1).count();
    letters >= 20 && letters * 2 >= count && bad * 50 <= count && !(tokens >= 16 && singles * 5 > tokens * 4)
}

/// Share of the page that is clearly darker than its paper, print aside: that hardly
/// darkens an area of a hundredth of the page's side.
pub fn dark_share(img: &RgbImage) -> f32 {
    let g = imageops::grayscale(&imageops::thumbnail(img, 100, 100));
    let mut v = g.into_raw();
    v.sort_unstable();
    let paper = v[v.len() * 9 / 10] as f32;
    v.partition_point(|t| (*t as f32) < 0.7 * paper) as f32 / v.len() as f32
}

/// A page drawn by a computer, much of it in grey or colour: without any grain at all, which
/// neither a scan nor a photo is.
pub fn drawn(img: &RgbImage) -> bool {
    let g = imageops::grayscale(img);
    let (w, h, side) = (g.width() as usize, g.height() as usize, 16);
    let (mut all, mut toned, mut even) = (0, 0, 0);
    for y in (0..(h + 1).saturating_sub(side)).step_by(side) {
        for x in (0..(w + 1).saturating_sub(side)).step_by(side) {
            let rows = || (y..y + side).map(|y| &g.as_raw()[y * w + x..y * w + x + side]);
            let mean = rows().flatten().map(|v| *v as usize).sum::<usize>() / (side * side);
            all += 1;
            if (60..240).contains(&mean) {
                toned += 1;
                even += rows().all(|r| r.iter().all(|v| *v == r[0])) as usize;
            }
        }
    }
    toned * 10 >= all * 4 && even * 2 >= toned.max(1)
}

/// Most of what is dark on the page is only shaded paper: evenly grey, and not very dark.
pub fn shaded(img: &RgbImage) -> bool {
    let small = imageops::thumbnail(img, 100, 100);
    let tone = |p: &Rgb<u8>| (p[0] as f32 + 2. * p[1] as f32 + p[2] as f32) / 4.;
    let mut v: Vec<f32> = small.pixels().map(tone).collect();
    v.sort_by(f32::total_cmp);
    let paper = v[v.len() * 9 / 10];
    let (mut dark, mut shade) = (0, 0);
    for (x, y, p) in small.enumerate_pixels().filter(|(.., p)| tone(p) < 0.7 * paper) {
        dark += 1;
        let next = small.get_pixel((x + 1).min(small.width() - 1), (y + 1).min(small.height() - 1));
        let grey = p.0.iter().max().unwrap() - p.0.iter().min().unwrap() < 30;
        shade += (grey && tone(p) > 0.35 * paper && (tone(p) - tone(next)).abs() < 0.06 * paper) as usize;
    }
    shade * 10 >= dark.max(1) * 7
}

/// Share of the page whose colour is stronger than `least`. Coloured paper has up to 120.
pub fn colour_share(img: &RgbImage, least: u8) -> f32 {
    let small = imageops::thumbnail(img, 100, 100);
    let strong = |p: &&Rgb<u8>| p.0.iter().max().unwrap() - p.0.iter().min().unwrap() > least;
    small.pixels().filter(strong).count() as f32 / small.pixels().len() as f32
}

pub fn photo(img: &RgbImage) -> bool {
    let (mut n, mut colored, mut mid, mut light) = (0, 0, 0, 0);
    for p in img.pixels().step_by(43) {
        let v = p.0;
        let y = (v[0] as u16 + 2 * v[1] as u16 + v[2] as u16) / 4;
        n += 1;
        if y >= 200 {
            light += 1;
        }
        if (35..200).contains(&y) {
            mid += 1;
        }
        if v.iter().max().unwrap() - v.iter().min().unwrap() > 38 {
            colored += 1;
        }
    }
    colored * 3 > n || (light * 4 < n && mid * 2 > n)
}

/// Estimate paper from the upper quantile per tile, interpolate between tile
/// centres. Gray text on light paper benefits from a black-point adjustment.
/// Preserve colour annotations and shaded fields, avoid hard thresholds at text edges.
pub fn level(img: &mut RgbImage, dpi: f32) -> (u8, u8) {
    even_out(img, dpi, false)
}

/// The same for a sheet cut out of a photo, where the paper can lie in a deep shadow.
pub fn level_photo(img: &mut RgbImage, dpi: f32) -> (u8, u8) {
    even_out(img, dpi, true)
}

fn even_out(img: &mut RgbImage, dpi: f32, cut_out: bool) -> (u8, u8) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return (0, 10);
    }
    let tile = (dpi * 0.14).round().clamp(16., 64.) as usize;
    let (nx, ny) = (w.div_ceil(tile), h.div_ceil(tile));
    let g = imageops::grayscale(img);
    let gray = g.as_raw();
    let mut bg = vec![255f32; nx * ny];
    let mut flat = vec![false; nx * ny];
    // Lighter than the ground of the tile: white print.
    let mut top = vec![255f32; nx * ny];
    let mut global = [0usize; 256];
    for j in 0..ny {
        for i in 0..nx {
            let mut hist = [0usize; 256];
            let mut n = 0;
            for y in j * tile..h.min((j + 1) * tile) {
                for x in i * tile..w.min((i + 1) * tile) {
                    let v = gray[y * w + x] as usize;
                    hist[v] += 1;
                    global[v] += 1;
                    n += 1;
                }
            }
            let mut acc = 0;
            for (v, k) in hist.iter().enumerate() {
                acc += k;
                if acc * 10 >= n * 8 {
                    bg[j * nx + i] = v as f32;
                    let plateau: usize = hist[v.saturating_sub(2)..=(v + 2).min(255)].iter().sum();
                    flat[j * nx + i] = plateau * 10 >= n * 8 && n * 2 >= tile * tile;
                    break;
                }
            }
            let mut above = 0;
            top[j * nx + i] = (0..256).rev().find(|&v| {
                above += hist[v];
                above * 100 >= n * 3
            }).unwrap_or(255) as f32;
        }
    }
    let mut n = 0;
    let black = global
        .iter()
        .position(|v| {
            n += v;
            n * 250 >= w * h
        })
        .unwrap_or(0);
    // An abrupt step followed by a flat plateau is likely a shaded form field.
    // Flood only tiles of the same tone. Gradual changes remain correctable.
    let mut field = vec![false; bg.len()];
    let mut stack = Vec::new();
    let neighbors = |i: usize| {
        [
            if i % nx > 0 { i - 1 } else { i },
            if i % nx + 1 < nx { i + 1 } else { i },
            if i >= nx { i - nx } else { i },
            if i + nx < bg.len() { i + nx } else { i },
        ]
    };
    for i in 0..bg.len() {
        if flat[i]
            && bg[i] < 240.
            && neighbors(i).iter().any(|&j| bg[j] - bg[i] > 22.)
            && neighbors(i).iter().any(|&j| i != j && flat[j] && (bg[j] - bg[i]).abs() <= 1.)
        {
            field[i] = true;
            stack.push(i);
        }
    }
    while let Some(i) = stack.pop() {
        for j in neighbors(i) {
            if !field[j] && flat[j] && bg[j] < 240. && (bg[j] - bg[i]).abs() <= 1. {
                field[j] = true;
                stack.push(j);
            }
        }
    }
    keep_grainy_fields(&bg, &mut field, nx, ny);
    let mut shadow = if cut_out { deep_shadow(&bg, &top, nx, ny) } else { vec![false; bg.len()] };
    if shadow.contains(&true) && coloured_light(img, gray, &bg, &shadow, tile, nx) {
        shadow.fill(false);
    }
    // The tone changes so slowly that a part of it can pass for an even field.
    field.iter_mut().zip(&shadow).for_each(|(f, s)| *f &= !s);
    bridge_dark_spots(&mut bg, &mut shadow, nx, ny);
    let noise = ocr::noise_level(img);
    let gain = if (90..213).contains(&black) { (208. / (255 - black) as f32).clamp(1., 2.8) } else { 1. };
    let axis = |x: usize, end: usize| {
        let p = ((x as f32 + 0.5) / tile as f32 - 0.5).clamp(0., (end - 1) as f32);
        (p as usize, (p as usize + 1).min(end - 1), p.fract())
    };
    let xs: Vec<_> = (0..w).map(|x| axis(x, nx)).collect();
    for (y, row) in img.rows_mut().enumerate() {
        let (a, b, f) = axis(y, ny);
        for (x, p) in row.enumerate() {
            if field[(y / tile) * nx + x / tile] {
                continue;
            }
            let (l, r, s) = xs[x];
            let across = |j: usize| bg[j * nx + l] * (1. - s) + bg[j * nx + r] * s;
            let white = across(a) * (1. - f) + across(b) * f;
            let spread = p.0.iter().max().unwrap() - p.0.iter().min().unwrap();
            let neighbors = [a * nx + l, a * nx + r, b * nx + l, b * nx + r];
            let own = (y / tile) * nx + x / tile;
            let shaded = || white >= DEEPEST && (shadow[own] || bg[own] >= 145.) && neighbors.iter().any(|&i| shadow[i]);
            if spread > 24 || (white < 145. && !shaded()) {
                continue;
            }
            let delta = white - gray[y * w + x] as f32;
            // Do not bleach solid gray regions (tables and photographs).
            let step = neighbors.iter().map(|&i| (bg[i] - white).abs()).fold(0., f32::max);
            if step > 35. {
                continue;
            }
            let local_gain = if white > 227. { gain } else { 1. };
            let target = if delta < (7. + noise.min(7.) * 1.6) && white >= 216. {
                255.
            } else {
                (255. - delta * local_gain * 255. / white).clamp(0., 255.)
            };
            let correction = target - gray[y * w + x] as f32;
            for c in &mut p.0 {
                *c = (*c as f32 + correction).round().clamp(0., 255.) as u8;
            }
        }
    }
    (black as u8, (gain * 10.).round() as u8)
}

/// Shaded fields that a scanner made grainy: about one tone, and nearly everywhere at their rim
/// the tone changes all of a sudden. A shadow fades out on at least one side, and a small sheet
/// of grey paper is larger than a field.
fn keep_grainy_fields(bg: &[f32], field: &mut [bool], nx: usize, ny: usize) {
    let mut seen = field.to_vec();
    for start in 0..bg.len() {
        if seen[start] || !(145. ..240.).contains(&bg[start]) {
            continue;
        }
        seen[start] = true;
        let mut part = vec![start];
        let (mut k, mut rim, mut sharp, mut lighter, mut at_edge) = (0, 0, 0, 0, false);
        while k < part.len() {
            let i = part[k];
            let (x, y) = (i % nx, i / nx);
            k += 1;
            for (u, v) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                if u >= nx || v >= ny {
                    at_edge = true;
                    continue;
                }
                let j = v * nx + u;
                if (bg[j] - bg[start]).abs() <= 9. {
                    if !seen[j] {
                        seen[j] = true;
                        part.push(j);
                    }
                } else {
                    rim += 1;
                    sharp += ((bg[j] - bg[i]).abs() > 18.) as usize;
                    lighter += (bg[j] - bg[i] > 18.) as usize;
                }
            }
        }
        let side = |of: fn(usize, usize) -> usize| {
            let v = || part.iter().map(|i| of(*i, nx));
            v().max().unwrap() - v().min().unwrap() + 1
        };
        // A narrow one could be a piece of a fold's shadow, which goes on at its ends.
        let narrow = side(|i, nx| i % nx).min(side(|i, nx| i / nx)) <= 2;
        if narrow && sharp < rim {
            continue;
        }
        if !at_edge && part.len() >= 6 && part.len() * 8 <= bg.len() && sharp * 10 >= rim * 9 && lighter * 3 >= rim {
            part.iter().for_each(|i| field[*i] = true);
        }
    }
}

/// The darkest paper in a shadow that is still made white.
const DEEPEST: f32 = 80.;

/// Paper in a deep shadow, too dark to pass for paper by its tone alone. It starts at the edge of
/// the page, only gets brighter from there and fades into the bright paper. Pictures go up and
/// down, fields and the lid of a scanner have a sudden rim, and only a banner has white print.
fn deep_shadow(bg: &[f32], top: &[f32], nx: usize, ny: usize) -> Vec<bool> {
    let dark = |i: usize| (DEEPEST..145.).contains(&bg[i]);
    let around = |i: usize| {
        let (x, y) = (i % nx, i / nx);
        [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)].into_iter().filter(move |(u, v)| *u < nx && *v < ny).map(move |(u, v)| v * nx + u)
    };
    // The rim of a tinted field: a step much larger than the ones before and behind it.
    let jump = |i: usize, j: usize| {
        let d = bg[j] - bg[i];
        let on = |from: usize, a: usize, b: usize| {
            let (x, y) = ((from % nx + b % nx).checked_sub(a % nx)?, (from / nx + b / nx).checked_sub(a / nx)?);
            (x < nx && y < ny).then_some(y * nx + x)
        };
        let before = on(i, j, i).map_or(0., |k| (bg[i] - bg[k]) * d.signum());
        let after = on(j, i, j).map_or(0., |k| (bg[k] - bg[j]) * d.signum());
        d.abs() >= 6. && d.abs() > 2. * before.max(after).max(0.) + 2.
    };
    let slow = |i: usize, j: usize| (bg[j] - bg[i]).abs() <= 12. && !jump(i, j);
    let mut tones: Vec<f32> = bg.iter().copied().filter(|v| *v >= 145.).collect();
    tones.sort_by(f32::total_cmp);
    let paper = tones.get(tones.len() * 3 / 4).copied().unwrap_or(255.);
    let mut seen = vec![false; bg.len()];
    let mut shadow = vec![false; bg.len()];
    for start in 0..bg.len() {
        if seen[start] || !dark(start) {
            continue;
        }
        seen[start] = true;
        let mut part = vec![start];
        let (mut k, mut rim, mut fading, mut jumps, mut inner, mut even) = (0, 0, 0, 0, 0, 0);
        while k < part.len() {
            let i = part[k];
            k += 1;
            for j in around(i) {
                if dark(j) {
                    inner += 1;
                    even += slow(i, j) as usize;
                    if slow(i, j) && !seen[j] {
                        seen[j] = true;
                        part.push(j);
                    }
                } else if bg[j] >= DEEPEST {
                    rim += 1;
                    fading += (bg[j] - bg[i] <= 18.) as usize;
                    jumps += jump(i, j) as usize;
                }
            }
        }
        let white_print = part.iter().filter(|&&i| top[i] > bg[i] + 40.).count();
        if rim == 0 || fading * 10 < rim * 7 || even * 10 < inner * 9 || white_print >= 3 || jumps >= 4 {
            continue;
        }
        // It has to fade into the paper itself, a banner ends before.
        let mut on = part.clone();
        let mut known: std::collections::HashSet<usize> = part.iter().copied().collect();
        let mut brightest = 0f32;
        while let Some(i) = on.pop() {
            brightest = brightest.max(bg[i]);
            on.extend(around(i).filter(|&j| bg[j] >= DEEPEST && (bg[j] - bg[i]).abs() <= 20. && known.insert(j)));
        }
        if brightest < paper - 20. {
            continue;
        }
        // From the edge of the page inwards, always on from the darkest place reached so far.
        let mut reached = std::collections::HashSet::new();
        let mut open: std::collections::BinaryHeap<_> = part
            .iter()
            .filter(|&&i| i % nx == 0 || i % nx + 1 == nx || i < nx || i + nx >= bg.len())
            .map(|&i| (std::cmp::Reverse(bg[i] as u8), i))
            .collect();
        while let Some((std::cmp::Reverse(level), i)) = open.pop() {
            if reached.insert(i) {
                let on = around(i).filter(|&j| dark(j) && slow(i, j) && bg[j] + 3. >= level as f32);
                open.extend(on.map(|j| (std::cmp::Reverse(level.max(bg[j] as u8)), j)));
            }
        }
        if (part.len() - reached.len()) * 100 <= part.len() {
            // What was not reached is a small field.
            reached.iter().for_each(|i| shadow[*i] = true);
        }
    }
    shadow
}

/// Paper in coloured light: too coloured pixels are not made white, so a part of the page would
/// stay dark in the middle of white.
fn coloured_light(img: &RgbImage, gray: &[u8], bg: &[f32], shadow: &[bool], tile: usize, nx: usize) -> bool {
    let mut tones: Vec<f32> = bg.iter().copied().filter(|v| *v >= 145.).collect();
    tones.sort_by(f32::total_cmp);
    let Some(&bright) = tones.get(tones.len() * 3 / 4) else { return true };
    // Number of pixels and the coloured ones, in the bright paper and in the shadow.
    let mut seen = [[0usize; 2]; 2];
    for (x, y, p) in img.enumerate_pixels().step_by(7) {
        let i = (y as usize / tile) * nx + x as usize / tile;
        if (shadow[i] || bg[i] >= bright) && (gray[y as usize * img.width() as usize + x as usize] as f32 - bg[i]).abs() <= 10. {
            let spread = p.0.iter().max().unwrap() - p.0.iter().min().unwrap();
            seen[shadow[i] as usize][0] += 1;
            seen[shadow[i] as usize][1] += (spread > 24) as usize;
        }
    }
    let [[paper, coloured], [dark, tinted]] = seen;
    coloured * 2 > paper || tinted * 10 > dark
}

/// Tiles without any paper, no more than three each way: a punch hole on a dark lid, a blot.
/// Around them the paper is as bright as next to them.
fn bridge_dark_spots(bg: &mut [f32], shadow: &mut [bool], nx: usize, ny: usize) {
    let mut seen = vec![false; bg.len()];
    for start in 0..bg.len() {
        if seen[start] || bg[start] >= 145. || shadow[start] {
            continue;
        }
        seen[start] = true;
        let mut spot = vec![start];
        let [mut x0, mut y0, mut x1, mut y1] = [start % nx, start / nx, start % nx, start / nx];
        let mut k = 0;
        while k < spot.len() {
            let (x, y) = (spot[k] % nx, spot[k] / nx);
            k += 1;
            [x0, y0, x1, y1] = [x0.min(x), y0.min(y), x1.max(x), y1.max(y)];
            for (i, j) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                if i < nx && j < ny && !seen[j * nx + i] && bg[j * nx + i] < 145. && !shadow[j * nx + i] {
                    seen[j * nx + i] = true;
                    spot.push(j * nx + i);
                }
            }
        }
        if x1 - x0 > 2 || y1 - y0 > 2 {
            continue;
        }
        let rim = (y0.saturating_sub(1)..=(y1 + 1).min(ny - 1)).flat_map(|y| (x0.saturating_sub(1)..=(x1 + 1).min(nx - 1)).map(move |x| y * nx + x));
        let mut paper: Vec<f32> = rim.filter(|&i| bg[i] >= 145. || shadow[i]).map(|i| bg[i]).collect();
        paper.sort_by(f32::total_cmp);
        if let Some(v) = paper.get(paper.len() / 2) {
            spot.iter().for_each(|i| (bg[*i], shadow[*i]) = (*v, *v < 145.));
        }
    }
}

/// Take out what is no writing: grain, scribbles and print showing through from the back come
/// out as a few letters nobody is sure of. Measured on drawn pages: real words are above 90 %
/// certain, invented ones below 80 %. Longer words, numbers and `known` words get the benefit of
/// the doubt, they may be handwriting. A page that is mostly hard to read stays as it is.
/// Returns the number of words left out; the certainty of the page still counts them.
pub fn drop_noise(t: &mut PageText, known: impl Fn(&str) -> bool) -> usize {
    // Words of one text box have its height; a line can have several boxes.
    let same = |a: &ocr::Word, b: &ocr::Word| a.y0 == b.y0 && a.y1 == b.y1;
    let mut heights: Vec<f32> = t.lines.iter().filter(|l| l.vertical == 0).flat_map(|l| &l.words).map(|w| w.y1 - w.y0).collect();
    heights.sort_by(f32::total_cmp);
    let usual = heights.get(heights.len() / 2).copied().unwrap_or(0.);
    let noise = |b: &[ocr::Word]| {
        if b.iter().any(|w| w.foreign || known(w.text.trim_matches(|c: char| !c.is_alphanumeric()))) {
            return false;
        }
        let sure = b.iter().map(|w| w.conf).sum::<f32>() / b.len() as f32;
        let figures = b.iter().flat_map(|w| w.text.chars()).filter(|c| c.is_ascii_digit()).count();
        let longest = b.iter().map(|w| w.text.chars().filter(|c| c.is_alphanumeric()).count()).max().unwrap_or(0);
        let tiny = b[0].y1 - b[0].y0 < 0.4 * usual;
        sure < match (figures, longest) {
            (3.., _) => 0.,
            (1.., _) => 0.5,
            _ if tiny => 0.9,
            (_, 5..) => 0.5,
            (_, 4) => 0.6,
            _ => 0.78,
        }
    };
    let all: usize = t.lines.iter().map(|l| l.words.len()).sum();
    let mut bad = Vec::new();
    for l in t.lines.iter().filter(|l| l.vertical == 0) {
        bad.extend(l.words.chunk_by(same).filter(|b| noise(b)).flatten().map(|w| w.conf));
    }
    if bad.is_empty() || bad.len() * 2 > all {
        return 0;
    }
    for l in t.lines.iter_mut().filter(|l| l.vertical == 0) {
        l.words = l.words.chunk_by(same).filter(|b| !noise(b)).flatten().cloned().collect();
    }
    t.lines.retain(|l| !l.words.is_empty());
    let n = bad.len();
    t.left_out.extend(bad);
    n
}

/// How far print and paper differ in the box of a word, in grey levels. Light print on dark
/// counts as well. A few pixels are enough, about a full stop: a share of the box would miss a
/// black minus or a "1", as the boxes are often much larger than the print.
fn contrast(img: &RgbImage, w: &ocr::Word) -> f32 {
    let (x0, y0) = (w.x0.max(0.) as u32, w.y0.max(0.) as u32);
    let (x1, y1) = ((w.x1.ceil().max(0.) as u32).min(img.width()), (w.y1.ceil().max(0.) as u32).min(img.height()));
    let mut tones = [0u32; 256];
    for (x, y) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))) {
        let [r, g, b] = img.get_pixel(x, y).0;
        tones[((r as u32 + 2 * g as u32 + b as u32) / 4) as usize] += 1;
    }
    let all: u32 = tones.iter().sum();
    if all == 0 {
        return 0.;
    }
    // The tone of the n-th darkest or lightest pixel.
    let nth = |n: u32, from_light: bool| {
        let mut sum = 0;
        (0..256).map(|t| if from_light { 255 - t } else { t }).find(|t| {
            sum += tones[*t];
            sum > n
        })
    };
    let spot = (((y1 - y0) as f32).powi(2) * 0.01).max(3.) as u32;
    let paper = nth(all / 2, false).unwrap_or(255);
    let dark = nth(spot, false).unwrap_or(paper);
    let light = nth(spot, true).unwrap_or(paper);
    paper.saturating_sub(dark).max(light.saturating_sub(paper)) as f32
}

/// Take out words where the finished page shows next to nothing: the recognition also finds
/// "words" in shadows and in what is left of the back, mirrored print even with a certainty of
/// 95 %. Unlike in `drop_noise` figures and dictionary words are no excuse, nobody could check
/// them on the page. Measured on 8,600 words: no real one was both that pale and below 96 %, but two
/// thirds of the invented ones. The certainty is that of the text box, in mirrored print single short words look sure.
/// Returns the number of words left out.
pub fn drop_unseen(t: &mut PageText, img: &RgbImage) -> usize {
    let mut usual: Vec<f32> = t.lines.iter().flat_map(|l| &l.words).filter(|w| w.conf >= 0.9).map(|w| contrast(img, w)).collect();
    if usual.len() < 8 {
        return 0;
    }
    usual.sort_by(f32::total_cmp);
    // A pale stamp stays, however black the rest of the page is.
    let least = (0.22 * usual[usual.len() / 2]).min(45.);
    let mut dropped = Vec::new();
    for l in &mut t.lines {
        let mut kept = Vec::with_capacity(l.words.len());
        for b in l.words.chunk_by(|a, b| a.y0 == b.y0 && a.y1 == b.y1) {
            let sure = b.iter().map(|w| w.conf).sum::<f32>() / b.len() as f32 >= 0.96;
            for w in b {
                // Marks alone are never invented words, and the dots between the parts of a
                // letterhead are smaller than what counts as print here.
                let mark = !w.text.contains(char::is_alphanumeric);
                // The box is an estimate, that of a single character can lie beside its print.
                let mut place = w.clone();
                if w.text.chars().count() == 1 {
                    let beside = 0.25 * (w.y1 - w.y0);
                    (place.x0, place.x1) = (w.x0 - beside, w.x1 + beside);
                }
                if sure || mark || contrast(img, &place) >= least {
                    kept.push(w.clone());
                } else {
                    dropped.push(w.conf);
                }
            }
        }
        l.words = kept;
    }
    t.lines.retain(|l| !l.words.is_empty());
    let n = dropped.len();
    t.left_out.extend(dropped);
    n
}

/// "§ 3" is often read as "§3". Put the space back where the print shows it; some documents
/// really write it without one. Returns the number of words divided.
pub fn space_after_section_sign(t: &mut PageText, img: &RgbImage) -> usize {
    let mut n = 0;
    for l in t.lines.iter_mut().filter(|l| l.vertical == 0) {
        for j in (0..l.words.len()).rev() {
            let w = &l.words[j];
            let text: Vec<char> = w.text.chars().collect();
            let opening = text.iter().take_while(|c| "([„\"'".contains(**c)).count();
            let signs = text[opening..].iter().take_while(|c| **c == '§').count();
            let start = opening + signs;
            if signs == 0 || !text.get(start).is_some_and(char::is_ascii_digit) {
                continue;
            }
            let height = w.y1 - w.y0;
            // The box is an estimate, but the word before does not belong to it.
            let left = if j == 0 { 0. } else { (l.words[j - 1].x1 + w.x0) / 2. };
            let (x0, x1) = ((w.x0 - 0.15 * height).max(left).max(0.) as u32, (w.x1.ceil().max(0.) as u32).min(img.width()));
            // The upper and lower part may belong to a fold or the neighbouring lines.
            let (y0, y1) = ((w.y0 + 0.2 * height).max(0.) as u32, ((w.y1 - 0.2 * height).max(0.) as u32).min(img.height()));
            let half = contrast(img, w) / 2.;
            let paper = median_tone(img, (x0, w.y0.max(0.) as u32, x1, (w.y1.max(0.) as u32).min(img.height())));
            let print = |x: u32| {
                let differs = |y: &u32| {
                    let [r, g, b] = img.get_pixel(x, *y).0;
                    (paper - (r as f32 + 2. * g as f32 + b as f32) / 4.).abs() > half
                };
                (y0..y1).filter(differs).count() as u32
            };
            // Strips of print from left to right with their greatest height: the signs, then
            // the first figure.
            let (mut strips, mut inside) = (Vec::<(u32, u32, u32)>::new(), false);
            for x in x0..x1 {
                let rows = print(x);
                match strips.last_mut() {
                    Some(s) if rows > 1 && inside => (s.1, s.2) = (x + 1, s.2.max(rows)),
                    _ if rows > 1 => strips.push((x, x + 1, rows)),
                    _ => {}
                }
                inside = rows > 1;
            }
            // A speck is narrow and low, a "1" only narrow. What touches the left edge is
            // the end of something else.
            strips.retain(|s| s.0 > x0 && ((s.1 - s.0) as f32 > 0.08 * height || s.2 * 2 > y1 - y0));
            if opening > 0 && strips.len() != text.len() {
                continue;
            }
            let (Some(sign), Some(figure)) = (strips.get(start - 1), strips.get(start)) else { continue };
            // The gap in widths of the sign, in twelve typefaces and on real scans: up to 0.5
            // without a space and from 0.72 with one. A "1" has more room around it, up to
            // 0.71 without and from 0.82 with a space.
            let least = if text[start] == '1' { 0.77 } else { 0.62 };
            if ((figure.0 - sign.1) as f32) < least * (sign.1 - sign.0) as f32 {
                continue;
            }
            let mut tail = w.clone();
            tail.text = text[start..].iter().collect();
            tail.x0 = figure.0 as f32;
            let head = &mut l.words[j];
            head.text = text[..start].iter().collect();
            head.x1 = sign.1 as f32;
            // A doubt about the number is not one about the sign.
            head.check_number = false;
            head.evidence.clear();
            l.words.insert(j + 1, tail);
            n += 1;
        }
    }
    n
}

fn median_tone(img: &RgbImage, (x0, y0, x1, y1): (u32, u32, u32, u32)) -> f32 {
    let mut tones: Vec<u32> = (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .map(|(x, y)| {
            let [r, g, b] = img.get_pixel(x, y).0;
            (r as u32 + 2 * g as u32 + b as u32) / 4
        })
        .collect();
    if tones.is_empty() {
        return 255.;
    }
    let middle = tones.len() / 2;
    *tones.select_nth_unstable(middle).1 as f32
}

/// Old-style figures: their zero looks like the letter o ("2o26", "85,0o"). A last o after a
/// whole number may be a degree sign ("20o") and stays.
pub fn round_zeros(t: &mut PageText) {
    for w in t.lines.iter_mut().flat_map(|l| &mut l.words) {
        let c: Vec<char> = w.text.chars().collect();
        let figures = c.iter().filter(|c| c.is_ascii_digit()).count();
        if figures < 2 || !c.contains(&'o') || !c.iter().all(|c| c.is_ascii_digit() || "o.,:-/€%()".contains(*c)) {
            continue;
        }
        let round = |c: &&char| **c == 'o';
        let zero = |i: usize| {
            let next = c[i..].iter().find(|c| !round(c));
            let before = c[..i].iter().rev().find(|c| !round(c) && !c.is_ascii_digit());
            next.is_some_and(char::is_ascii_digit) || matches!(before, Some('.' | ','))
        };
        w.text = c.iter().enumerate().map(|(i, v)| if *v == 'o' && zero(i) { '0' } else { *v }).collect();
    }
}

/// Select the text angle using local contrast edges, independent of paper
/// brightness and away from the scanner frame. Fractional row votes avoid
/// favouring integer slopes. A narrow second search resolves sub-degree skew.
pub fn skew(img: &RgbImage) -> f32 {
    let scale = (1550. / img.width().max(img.height()) as f32).min(1.);
    let gray = imageops::grayscale(img);
    let g = if scale < 1. {
        imageops::resize(
            &gray,
            ((img.width() as f32 * scale) as u32).max(1),
            ((img.height() as f32 * scale) as u32).max(1),
            imageops::FilterType::Triangle,
        )
    } else {
        gray
    };
    let (w, h) = (g.width() as usize, g.height() as usize);
    if w < 60 || h < 60 {
        return 0.;
    }
    let mut points = vec![];
    let a = g.as_raw();
    for y in (h / 32).max(3)..h - (h / 32).max(3) {
        for x in w / 32..w - w / 32 {
            let i = y * w + x;
            if a[i] < 205 && a[i - 2 * w].saturating_sub(a[i]) > 50 {
                points.push((x as f32, y as f32));
            }
        }
    }
    if points.len() > w * h / 8 {
        return 0.;
    }
    let angle = project(&points, w, h);
    if angle.abs() > 0.2 {
        return angle;
    }
    // Soft edges on thermal paper can span more than two pixels. Use
    // locally dark ink relative to a running box mean as a second signal.
    let mut sum = vec![0u64; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0;
        for x in 0..w {
            row += a[y * w + x] as u64;
            sum[(y + 1) * (w + 1) + x + 1] = sum[y * (w + 1) + x + 1] + row;
        }
    }
    let at = |x: usize, y: usize| sum[y * (w + 1) + x];
    points.clear();
    let r = (w.max(h) / 84).clamp(6, 20);
    for y in r.max(h / 25)..h - r.max(h / 25) {
        for x in r.max(w / 20)..w - r.max(w / 20) {
            let v = at(x + r, y + r) + at(x - r, y - r) - at(x - r, y + r) - at(x + r, y - r);
            if (a[y * w + x] as u64 + 40) * ((4 * r * r) as u64) < v {
                points.push((x as f32, y as f32));
            }
        }
    }
    if points.len() > w * h / 6 {
        return angle;
    }
    let alt = project(&points, w, h);
    if alt.abs() > 0.25 {
        alt
    } else {
        angle
    }
}
fn project(points: &[(f32, f32)], w: usize, h: usize) -> f32 {
    if points.len() < 120 {
        return 0.;
    }
    let score = |angle: f32| {
        let t = angle.to_radians().tan();
        let mut row = vec![0f64; h + w / 2 + 6];
        for &(x, y) in points.iter().step_by(points.len().div_ceil(48000)) {
            let v = y + (w as f32 * 0.5 - x) * t + w as f32 * 0.25;
            row[v as usize] += (1. - v.fract()) as f64;
            row[v as usize + 1] += v.fract() as f64;
        }
        row.windows(3).map(|r| (r[0] + 2. * r[1] + r[2]).powi(2)).sum::<f64>()
    };
    let zero = score(0.);
    let mut best = (0., zero);
    for k in -48..=48 {
        let angle = k as f32 * 0.25;
        let v = score(angle);
        if v > best.1 {
            best = (angle, v);
        }
    }
    // A small slip placed obliquely on a larger sheet can exceed 12°.
    // Require a much clearer peak before accepting such a large rotation.
    let central = best.1;
    let mut outer = best;
    for k in 49..=80 {
        for sign in [-1., 1.] {
            let angle = k as f32 * 0.25 * sign;
            let v = score(angle);
            if v > outer.1 {
                outer = (angle, v);
            }
        }
    }
    if outer.1 > central * 1.10 && outer.1 > zero * 1.20 && outer.0.abs() < 20. {
        best = outer;
    }
    let center = best.0;
    for k in -12..=12 {
        let angle = center + k as f32 * 0.02;
        let v = score(angle);
        if v > best.1 {
            best = (angle, v);
        }
    }
    if best.1 < zero * 1.025 || (center.abs() == 12. && best.0.abs() > 11.9) || best.0.abs() > 19.9 || best.0.abs() < 0.09 {
        0.
    } else {
        best.0
    }
}

/// Long receipts can curve gradually along the feed direction. Fit
/// angle = middle + drift * relative_height, requiring independent
/// support near both ends. Two unrelated slips must not form one arc.
fn receipt_angles(img: &RgbImage) -> Option<(f64, f64)> {
    let (width, height) = img.dimensions();
    let aspect = height as f64 / width as f64;
    if width < 240 || !(2.5..=10.).contains(&aspect) {
        return None;
    }
    let w = width.min(680) as usize;
    let h = (w as f64 * aspect).round() as usize;
    let gray = imageops::grayscale(img);
    let g = imageops::resize(&gray, w as u32, h as u32, imageops::FilterType::Triangle);
    let bands = (aspect * 1.7).round().clamp(6., 12.) as usize;
    let mut samples = Vec::new();
    for i in 0..bands {
        let (lo, hi) = (i * h / bands, (i + 1) * h / bands);
        let mut points = vec![];
        for y in lo + 3..hi {
            for x in w / 32..w - w / 32 {
                let p = y * w + x;
                if g.as_raw()[p] < 200 && g.as_raw()[p - 3 * w].saturating_sub(g.as_raw()[p]) > 45 {
                    points.push((x as f32, (y - lo) as f32));
                }
            }
        }
        if points.len() < w || points.len() > w * (hi - lo) / 6 {
            continue;
        }
        let a = project(&points, w, hi - lo) as f64;
        if a.abs() < 13. {
            samples.push(((i as f64 + 0.5) / bands as f64 - 0.5, a));
        }
    }
    let n = samples.len() as f64;
    if samples.len() * 5 < bands * 4 || samples.first()?.0 > -0.3 || samples.last()?.0 < 0.3 {
        return None;
    }
    let mean = samples.iter().map(|p| p.0).sum::<f64>() / n;
    let avg = samples.iter().map(|p| p.1).sum::<f64>() / n;
    let drift = samples.iter().map(|(x, y)| (x - mean) * (y - avg)).sum::<f64>()
        / samples.iter().map(|(x, _)| (x - mean).powi(2)).sum::<f64>();
    let mid = avg - mean * drift;
    let error = samples.iter().map(|(x, y)| (y - mid - x * drift).powi(2)).sum::<f64>() / n;
    if !(2.5..=16.).contains(&drift.abs())
        || error > 0.42
        || error > drift * drift * 0.008
        || samples.iter().any(|(x, y)| (y - mid - x * drift).abs() > 1.3)
    {
        return None;
    }
    Some((mid, drift))
}

pub fn straighten_receipt(img: &RgbImage) -> Option<(RgbImage, f64, f64)> {
    let (mid, drift) = receipt_angles(img)?;
    let (w, h) = img.dimensions();
    let (cx, cy) = ((w - 1) as f64 / 2., (h - 1) as f64 / 2.);
    let a = mid.to_radians();
    let k = drift.to_radians() / h as f64;
    let (s, c) = a.sin_cos();
    // Invert the circular map at the perimeter to preserve all margins.
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut include = |x: u32, y: u32| {
        let (dx, dy) = (x as f64 - cx, y as f64 - cy);
        let (u, v) = (1. + k * (dx * c + dy * s), k * (dy * c - dx * s));
        let (i, j) = ((u.hypot(v) - 1.) / k, v.atan2(u) / k);
        bounds[0] = bounds[0].min(i);
        bounds[1] = bounds[1].min(j);
        bounds[2] = bounds[2].max(i);
        bounds[3] = bounds[3].max(j);
    };
    for x in 0..w {
        include(x, 0);
        include(x, h - 1);
    }
    for y in 0..h {
        include(0, y);
        include(w - 1, y);
    }
    let [left, top, right, bottom] = bounds;
    let (nw, nh) = ((right - left).ceil() as u32 + 3, (bottom - top).ceil() as u32 + 3);
    if u64::from(nw) * u64::from(nh) > u64::from(w) * u64::from(h) * 2 {
        return None;
    }
    let mut flat = RgbImage::from_pixel(nw, nh, Rgb([255; 3]));
    for (y, row) in flat.rows_mut().enumerate() {
        let (sn, cs) = (a + k * (y as f64 + top - 1.)).sin_cos();
        let (x0, y0) = (cx + (cs - c) / k, cy + (sn - s) / k);
        for (x, p) in row.enumerate() {
            let u = x as f64 + left - 1.;
            let (xx, yy) = (x0 + cs * u, y0 + sn * u);
            if xx < -0.5 || yy < -0.5 || xx > w as f64 - 0.5 || yy > h as f64 - 0.5 {
                continue;
            }
            let (xx, yy) = (xx.max(0.), yy.max(0.));
            let (i, j) = (xx as u32, yy as u32);
            let (i1, j1) = ((i + 1).min(w - 1), (j + 1).min(h - 1));
            let (fx, fy) = (xx.fract(), yy.fract());
            for ch in 0..3 {
                let sample = |r| img.get_pixel(i, r)[ch] as f64 * (1. - fx) + img.get_pixel(i1, r)[ch] as f64 * fx;
                p[ch] = (sample(j) * (1. - fy) + sample(j1) * fy).round() as u8;
            }
        }
    }
    Some((flat, mid - drift / 2., mid + drift / 2.))
}

/// Expand only if foreground would leave the original page during rotation.
pub fn rotate(img: &RgbImage, deg: f32) -> RgbImage {
    let (w, h) = img.dimensions();
    let (s, c) = deg.to_radians().sin_cos();
    let (cx, cy) = (w as f32 / 2., h as f32 / 2.);
    let (mut px, mut py) = (0., 0.);
    for (x, y, p) in img.enumerate_pixels() {
        if p.0.iter().all(|v| *v >= 172) {
            continue;
        }
        let (dx, dy) = (x as f32 - cx, y as f32 - cy);
        px = f32::max(px, (c * dx + s * dy).abs() - cx + 2.);
        py = f32::max(py, (-s * dx + c * dy).abs() - cy + 2.);
    }
    let (px, py) = (px.ceil() as u32, py.ceil() as u32);
    if (w as u64 + 2 * px as u64) * (h as u64 + 2 * py as u64) > 2 * w as u64 * h as u64 {
        return img.clone();
    }
    if px == 0 && py == 0 {
        return ocr::rotate_small(img, deg);
    }
    let mut padded = RgbImage::from_pixel(w + 2 * px, h + 2 * py, Rgb([255; 3]));
    imageops::replace(&mut padded, img, px as i64, py as i64);
    ocr::rotate_small(&padded, deg)
}

/// How far the text lines of a straightened page bend or fan out, in millimetres: the largest
/// distance from a straight line in the direction of the page. Taken for bands of the page, of
/// which a quarter may be worse, since tables and pictures mislead it. The page is cut into
/// bands and upright strips; the rows of neighbouring strips are shifted until they match.
/// None if no line is long enough, as in narrow columns.
pub fn line_bend(img: &RgbImage, dpi: f32) -> Option<f32> {
    const STRIPS: usize = 12;
    const BANDS: usize = 8;
    let scale = 1500. / img.width().max(img.height()).max(1) as f32;
    let (w, h) = ((img.width() as f32 * scale).round() as u32, (img.height() as f32 * scale).round() as u32);
    let gray = imageops::resize(&imageops::grayscale(img), w.max(1), h.max(1), imageops::FilterType::Triangle);
    let mm = 25.4 / (dpi * scale);
    let (sw, bh) = (w as usize / STRIPS, h as usize / BANDS);
    let reach = ((4. / mm) as usize).max(4).min(bh / 3);
    if sw < 8 || bh < 30 {
        return None;
    }
    let mut lines: Vec<Vec<(f32, f32)>> = vec![];
    for band in 0..BANDS {
        // Ink per row in each strip; None: too little print, or a picture.
        let rows: Vec<Option<Vec<f32>>> = (0..STRIPS)
            .map(|s| {
                let ink = |y: usize| -> f32 {
                    (s * sw..(s + 1) * sw).map(|x| 200u8.saturating_sub(gray.get_pixel(x as u32, (band * bh + y) as u32)[0]).min(120) as f32 / 120.).sum()
                };
                let mut v: Vec<f32> = (0..bh).map(ink).collect();
                let (sum, max) = (v.iter().sum::<f32>(), v.iter().fold(0f32, |a, b| a.max(*b)));
                let full = v.iter().filter(|r| **r > max * 0.3).count();
                v.iter_mut().for_each(|r| *r -= sum / bh as f32);
                (sum > 0.012 * (sw * bh) as f32 && full * 4 < bh * 3).then_some(v)
            })
            .collect();
        let mut line: Vec<(f32, f32)> = vec![];
        for s in 0..=STRIPS {
            let here = rows.get(s).and_then(Option::as_ref);
            let before = s.checked_sub(1).and_then(|b| rows[b].as_ref());
            let step = here.zip(before).and_then(|(b, a)| {
                let norm = (a.iter().map(|v| v * v).sum::<f32>() * b.iter().map(|v| v * v).sum::<f32>()).sqrt() + 1e-6;
                let fit = |d: usize| (reach..bh - reach).map(|y| a[y] * b[y + d - reach]).sum::<f32>();
                let best = (0..=2 * reach).map(|d| (fit(d), d)).fold((f32::MIN, 0), |a, b| if b.0 > a.0 { b } else { a });
                (best.0 >= 0.45 * norm).then_some(best.1 as f32 - reach as f32)
            });
            if let (Some(step), Some(&(_, y))) = (step, line.last()) {
                line.push((s as f32, y + step));
                continue;
            }
            let next = here.map(|_| (s as f32, 0.)).into_iter().collect();
            let done = std::mem::replace(&mut line, next);
            if done.len() >= 5 {
                lines.push(done);
            }
        }
    }
    let middle = |l: &[(f32, f32)]| {
        let n = l.len() as f32;
        (l.iter().map(|p| p.0).sum::<f32>() / n, l.iter().map(|p| p.1).sum::<f32>() / n)
    };
    let mut slopes: Vec<f32> = lines
        .iter()
        .map(|l| {
            let (mx, my) = middle(l);
            l.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f32>() / l.iter().map(|p| (p.0 - mx).powi(2)).sum::<f32>()
        })
        .collect();
    slopes.sort_by(f32::total_cmp);
    let slope = (*slopes.get(slopes.len().checked_sub(1)? / 2)? + slopes[slopes.len() / 2]) / 2.;
    let mut bends: Vec<f32> = lines
        .iter()
        .map(|l| {
            let (mx, my) = middle(l);
            l.iter().map(|p| (p.1 - my - slope * (p.0 - mx)).abs()).fold(0., f32::max) * mm
        })
        .collect();
    bends.sort_by(f32::total_cmp);
    Some(bends[(bends.len() - 1) * 3 / 4])
}

/// Usual sheets in inches: A3 to A6, B5 (and the Japanese one), Letter, Legal, Tabloid.
const SHEETS: [(f32, f32); 9] =
    [(11.693, 16.535), (8.268, 11.693), (5.827, 8.268), (4.134, 5.827), (6.929, 9.843), (7.165, 10.118), (8.5, 11.), (8.5, 14.), (11., 17.)];

/// The usual sheet a scan of this size comes from: scanners are off by a few millimetres.
pub fn usual_sheet(size: (f32, f32)) -> Option<(f32, f32)> {
    let near = |a: f32, b: f32| (a / b - 1.).abs() <= 0.025;
    SHEETS.iter().flat_map(|&(a, b)| [(a, b), (b, a)]).find(|s| near(size.0, s.0) && near(size.1, s.1))
}

/// Whether the resolution of a picture also holds for a sheet that was cut out of it (sizes in
/// inches). Phones name one that says nothing, and in a PDF their photos fill an A4 page.
pub fn from_scanner(picture: (f32, f32), sheet: (f32, f32), tilt: f64) -> bool {
    let glass = usual_sheet(picture).is_some() || (picture.0 / 8.5 - 1.).abs() < 0.025 && (picture.1 / 11.693 - 1.).abs() < 0.025;
    tilt < 0.08 && (usual_sheet(sheet).is_some() || glass && sheet.0.max(sheet.1) < 0.8 * picture.0.max(picture.1))
}

/// The resolution of a sheet cut out of a photo, whose true size nobody knows: A4 or Letter if
/// the sides fit to 8 %, as far as the focal length of the camera can mislead.
pub fn photo_dpi(w: u32, h: u32) -> Option<f32> {
    let (long, short) = (w.max(h) as f32, w.min(h) as f32);
    let (a, b) = SHEETS.into_iter().filter(|s| s.0 > 8. && s.0 < 9. && s.1 < 12.).min_by(|a, b| {
        let off = |s: &(f32, f32)| (long / short - s.1 / s.0).abs();
        off(a).total_cmp(&off(b))
    })?;
    ((long / short) / (b / a) - 1.).abs().le(&0.08).then(|| ((long * short) / (a * b)).sqrt())
}

/// Give the page the size of its sheet (inches) again, so that all pages of a document are
/// alike. A page that is far from it stays as it is.
pub fn fit_paper(img: RgbImage, dpi: &mut f32, paper: (f32, f32)) -> RgbImage {
    let paper = usual_sheet(paper).unwrap_or(paper);
    let near = |have: u32, inches: f32| (0.85..=1.18).contains(&(have as f32 / (inches * *dpi)));
    if near(img.width(), paper.0) && near(img.height(), paper.1) { resize_paper(img, dpi, paper) } else { img }
}

/// The colour of the paper: what most of the outer edge looks like.
fn edge_colour(img: &RgbImage) -> [u8; 3] {
    let (w, h) = img.dimensions();
    let mut edge = vec![[0u32; 256]; 3];
    for (x, y, p) in img.enumerate_pixels() {
        if x < 3 || y < 3 || x + 3 >= w || y + 3 >= h {
            (0..3).for_each(|c| edge[c][p[c] as usize] += 1);
        }
    }
    std::array::from_fn(|c| {
        let (half, mut n) = (edge[c].iter().sum::<u32>() / 2, 0);
        (0..=255).find(|v| { n += edge[c][*v as usize]; n > half }).unwrap_or(255)
    })
}

/// Left, top, right and bottom of what is on the paper, pencil and pale stamps too, but not
/// single dots.
pub fn print_box(img: &RgbImage, dpi: f32) -> [u32; 4] {
    let ((w, h), margin) = (img.dimensions(), edge_colour(img));
    let (mut columns, mut rows) = (vec![0u32; w as usize], vec![0u32; h as usize]);
    for (x, y, p) in img.enumerate_pixels() {
        if (0..3).any(|c| p[c].abs_diff(margin[c]) > 24) {
            columns[x as usize] += 1;
            rows[y as usize] += 1;
        }
    }
    let least = (dpi / 50.).max(3.) as u32;
    let span = |n: &[u32]| {
        let first = n.iter().position(|v| *v >= least).unwrap_or(n.len() / 2) as u32;
        (first, n.iter().rposition(|v| *v >= least).map_or(first, |l| l as u32 + 1))
    };
    let ((x0, x1), (y0, y1)) = (span(&columns), span(&rows));
    [x0, y0, x1, y1]
}

/// Bring the page to this size (inches). Empty margin is cut off or added; if print is in the
/// way the page is reduced as far as needed.
pub fn resize_paper(img: RgbImage, dpi: &mut f32, paper: (f32, f32)) -> RgbImage {
    let (w, h) = img.dimensions();
    let size = |dpi: f32| ((paper.0 * dpi).round().max(1.) as u32, (paper.1 * dpi).round().max(1.) as u32);
    let (mut tw, mut th) = size(*dpi);
    if (tw, th) == (w, h) {
        return img;
    }
    let (margin, [x0, y0, x1, y1]) = (edge_colour(&img), print_box(&img, *dpi));
    let excess = ((x1 - x0) as f32 / tw as f32).max((y1 - y0) as f32 / th as f32);
    if excess > 1. {
        *dpi *= excess;
        (tw, th) = size(*dpi);
        (tw, th) = (tw.max(x1 - x0), th.max(y1 - y0));
    }
    // The middle of the page, moved so far that all print is on it.
    let start = |have: u32, want: u32, from: u32, to: u32| ((have as i64 - want as i64) / 2).clamp(to as i64 - want as i64, from as i64);
    let (x, y) = (start(w, tw, x0, x1), start(h, th, y0, y1));
    let mut page = RgbImage::from_pixel(tw, th, Rgb(margin));
    imageops::replace(&mut page, &img, -x, -y);
    page
}

/// Thermal prints and dot matrix originals often have discontinuous strokes.
/// This filter only touches the normalized OCR input at 48 px line height.
pub fn strengthen(line: &mut RgbImage) {
    let gray = imageops::grayscale(line);
    let mut histogram = [0usize; 256];
    for v in gray.as_raw() {
        histogram[*v as usize] += 1;
    }
    let quantile = |percent: usize| {
        let mut sum = 0;
        histogram
            .iter()
            .position(|k| {
                sum += k;
                sum * 100 >= gray.as_raw().len() * percent
            })
            .unwrap_or(255) as i32
    };
    let (low, high) = (quantile(3), quantile(84));
    if high - low < 20 {
        return;
    }
    let (w, h) = line.dimensions();
    for (x, y, p) in line.enumerate_pixels_mut() {
        let mut darkest = 255;
        for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
            for xx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                darkest = darkest.min(gray.get_pixel(xx, yy)[0] as i32);
            }
        }
        let v = (gray.get_pixel(x, y)[0] as i32 + 3 * darkest) / 4;
        *p = Rgb([((v - low) * 270 / (high - low)).clamp(0, 255) as u8; 3]);
    }
}

pub fn needs_stroke_retry(readings: &[Line]) -> bool {
    if readings.len() < 2 || readings[0].words.len() > 8 {
        return false;
    }
    let text = readings[0].text();
    let disputed = readings.iter().skip(1).filter(|l| l.text() != text).count();
    disputed > 0
        && readings.iter().flat_map(|l| &l.words).any(|w| {
            let n = w.text.chars().filter(|c| c.is_ascii_digit()).count();
            let mixed = n > 0 && w.text.chars().filter(|c| c.is_alphabetic()).count() >= 3;
            let price = n >= 2 && w.text.contains([',', '.']) && !amount(&w.text) && w.text.len() < 12;
            w.conf < 0.76 || (mixed && w.conf < 0.95) || (price && w.conf < 0.93)
        })
}

/// Only promote an amount that a second reading actually saw. Never fabricate
/// a digit by replacing letters in arbitrary identifiers.
fn amount(s: &str) -> bool {
    let s = s.trim_matches(|c: char| matches!(c, '€' | '$' | '-' | '+'));
    s.rsplit_once([',', '.']).is_some_and(|(a, b)| {
        !a.is_empty()
            && a.bytes().any(|c| c.is_ascii_digit())
            && a.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b','))
            && b.len() == 2
            && b.bytes().all(|c| c.is_ascii_digit())
    })
}
fn overlap(a: &ocr::Word, b: &ocr::Word) -> f32 {
    let dx = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.);
    let dy = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.);
    let intersection = dx * dy;
    intersection / ((a.x1 - a.x0) * (a.y1 - a.y0) + (b.x1 - b.x0) * (b.y1 - b.y0) - intersection).max(1.)
}

// Resolve zero/O only if the alternate word was actually read, with context
// for a weekday range or an initialism. Keep model / invoice numbers intact.
fn letter_context(w: &str, alt: &str, line: &str) -> bool {
    if !w.contains('0') || w.replace('0', "O") != alt || alt.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let weekday = |s: &str| matches!(s, "MO" | "DI" | "MI" | "DO" | "FR" | "SA" | "SO" | "TU" | "WE" | "TH" | "SU");
    if weekday(alt) && line.contains(':') && line.split_whitespace().any(weekday) && line.contains(['-', '–']) {
        return true;
    }
    let letters = alt.chars().filter(|c| c.is_ascii_uppercase()).count();
    letters >= 4 && alt.matches('.').count() >= 2 && alt.chars().all(|c| c.is_ascii_uppercase() || matches!(c, '.' | '-'))
}

/// Normalise only external punctuation. A different decimal separator or
/// a missing digit matters. Keep identifiers intact and flag doubtful amounts.
fn numeric_key(s: &str) -> String {
    s.trim_matches(|c: char| matches!(c, '€' | '$' | ':' | ';' | '(' | ')')).to_string()
}

fn conflict(word: &ocr::Word, votes: &std::collections::BTreeMap<&str, (usize, f32)>) -> bool {
    let count = word.text.chars().filter(|c| c.is_ascii_digit()).count();
    if count == 0 {
        return false;
    }
    if word.conf < 0.8 {
        return true;
    }
    if count < 2 {
        return false;
    }
    let key = numeric_key(&word.text);
    let same = 1 + votes.iter().filter(|(s, _)| numeric_key(s) == key).map(|(_, v)| v.0).sum::<usize>();
    let other = votes
        .iter()
        .filter(|(s, (_, score))| *score >= 0.68 && numeric_key(s) != key && s.chars().filter(|c| c.is_ascii_digit()).count() >= 2)
        .map(|(_, v)| v.0)
        .sum::<usize>();
    other >= 2 && other * 2 >= same
}

/// A tall sliver read as one or two characters may be a sideways block.
/// Re-read only that margin, never the main document. Require several
/// confident words and keep all ordinary horizontal text intact.
pub fn recover_margin(m: &ocr::Models, img: &RgbImage, params: &ocr::OcrParams, page: &mut PageText) -> bool {
    let (w, h) = (img.width(), img.height());
    if w < 350 || h < 500 || page.lines.len() < 5 {
        return false;
    }
    let suspicious =
        |v: &ocr::Word| (v.y1 - v.y0) > 0.42 * h as f32 && (v.y1 - v.y0) > 3. * (v.x1 - v.x0) && v.text.chars().count() <= 3;
    let Some(hit) =
        page.lines.iter().flat_map(|l| &l.words).find(|v| suspicious(v) && (v.x0 > 0.72 * w as f32 || v.x1 < 0.28 * w as f32))
    else {
        return false;
    };
    let width = w / 4;
    let offset = if hit.x0 > 0.5 * w as f32 { w - width } else { 0 };
    let inside = |v: &ocr::Word| {
        let x = (v.x0 + v.x1) * 0.5;
        x >= offset as f32 && x < (offset + width) as f32
    };
    if page.lines.iter().flat_map(|l| &l.words).any(|v| inside(v) && !suspicious(v) && v.text.chars().count() >= 3) {
        return false;
    }
    let crop = imageops::crop_imm(img, offset, 0, width, h).to_image();
    for dir in [-1, 1] {
        let sideways = ocr::rotate_quarter(&crop, if dir < 0 { 90 } else { 270 });
        let a = skew(&sideways);
        let upright = if a.abs() <= 10. && a.abs() > 0.08 {
            ocr::rotate_small(&sideways, a)
        } else if a.abs() > 10. {
            continue;
        } else {
            sideways
        };
        let Ok(mut extra) = m.recognize_page(&upright, params) else { continue };
        extra.lines.retain(|line| {
            line.height() < width as f32 * 0.28
                && line.words.iter().filter(|v| v.conf > 0.85 && v.text.chars().filter(|c| c.is_alphabetic()).count() >= 3).count()
                    >= 2
        });
        if extra.lines.is_empty() || extra.mean_confidence() < 0.86 || extra.lines.iter().map(|l| l.words.len()).sum::<usize>() < 7
        {
            continue;
        }
        let (s, c) = a.to_radians().sin_cos();
        let (cx, cy) = (h as f32 / 2., width as f32 / 2.);
        for line in &mut extra.lines {
            line.vertical = dir;
            line.x0 = w as f32;
            line.y0 = h as f32;
            line.x1 = 0.;
            line.y1 = 0.;
            for v in &mut line.words {
                let (dx, dy) = ((v.x0 + v.x1) / 2. - cx, (v.y0 + v.y1) / 2. - cy);
                let (x, y) = (cx + c * dx - s * dy, cy + s * dx + c * dy);
                let (u, t) = if dir < 0 { (y, h as f32 - x) } else { (width as f32 - y, x) };
                let (half_w, half_h) = ((v.y1 - v.y0) / 2., (v.x1 - v.x0) / 2.);
                v.x0 = offset as f32 + (u - half_w).max(0.);
                v.x1 = offset as f32 + (u + half_w).min(width as f32);
                v.y0 = (t - half_h).max(0.);
                v.y1 = (t + half_h).min(h as f32);
                if v.x1 <= v.x0 || v.y1 <= v.y0 {
                    return false;
                }
                line.x0 = line.x0.min(v.x0);
                line.x1 = line.x1.max(v.x1);
                line.y0 = line.y0.min(v.y0);
                line.y1 = line.y1.max(v.y1);
            }
        }
        for line in &mut page.lines {
            line.words.retain(|v| !(inside(v) && suspicious(v)));
        }
        page.lines.retain(|l| !l.words.is_empty());
        page.lines.extend(extra.lines);
        return true;
    }
    false
}

/// Join only explicit decimal fragments such as "21," + "31" when
/// nearby prices confirm the format. Never infer a missing digit or sign.
pub fn join_amounts(page: &mut PageText) -> usize {
    let mut joins = Vec::new();
    for (i, line) in page.lines.iter().enumerate() {
        if line.vertical != 0 {
            continue;
        }
        for (j, pair) in line.words.windows(2).enumerate() {
            let (a, b) = (&pair[0], &pair[1]);
            let h = (a.y1 - a.y0).min(b.y1 - b.y0);
            let gap = b.x0 - a.x1;
            if h < 2. || gap < -0.15 * h || gap > 0.6 * h || (a.y1 - b.y1).abs() > 0.25 * h {
                continue;
            }
            // A sequence like "1, 23 ,45" has two plausible boundaries.
            // Leave all three pieces to review instead of merging twice.
            if (a.text.ends_with([',', '.']) && line.words.get(j + 2).is_some_and(|w| w.text.starts_with([',', '.'])))
                || (b.text.starts_with([',', '.']) && j > 0 && line.words[j - 1].text.ends_with([',', '.']))
            {
                continue;
            }
            let whole = a.text.trim_start_matches(['-', '+', '$', '€']);
            let (integer, sep, frac) = if let Some(v) = whole.strip_suffix([',', '.']) {
                (v, &whole[v.len()..], b.text.as_str())
            } else if let Some(v) = b.text.strip_prefix([',', '.']) {
                (whole, &b.text[..1], v)
            } else {
                continue;
            };
            if !(1..=6).contains(&integer.len())
                || frac.len() != 2
                || !integer.bytes().chain(frac.bytes()).all(|d| d.is_ascii_digit())
            {
                continue;
            }
            let mut supporting = 0;
            let mut aligned = false;
            for row in &page.lines[i.saturating_sub(14)..(i + 15).min(page.lines.len())] {
                for w in &row.words {
                    if amount(&w.text) && w.text.rsplit_once(sep).is_some_and(|(_, v)| v.len() == 2) {
                        supporting += 1;
                        aligned |= (w.x1 - b.x1).abs() < h && (w.y1 - b.y1).abs() > 0.55 * h;
                    }
                }
            }
            if supporting >= 2 && aligned {
                joins.push((i, j));
            }
        }
    }
    for &(i, j) in joins.iter().rev() {
        let words = &mut page.lines[i].words;
        let right = words.remove(j + 1);
        let left = &mut words[j];
        left.text.push_str(&right.text);
        left.x1 = right.x1;
        left.conf = left.conf.min(right.conf);
        left.check_number |= right.check_number;
    }
    joins.len()
}

/// Split a fused word only at a visible whitespace gap that is clearly
/// larger than the other inter-letter gaps and yields two dictionary words.
pub fn split_print(page: &mut PageText, img: &RgbImage, dict: &crate::dict::Dictionary) -> usize {
    let mut n = 0;
    for line in &mut page.lines {
        if line.vertical != 0 {
            continue;
        }
        for j in (0..line.words.len()).rev() {
            let word = &line.words[j];
            let text = &word.text;
            if !(7..=30).contains(&text.len()) || !text.bytes().all(|c| c.is_ascii_alphabetic()) || dict.contains(text) {
                continue;
            }
            let (x0, x1) = (word.x0 as u32, (word.x1 as u32).min(img.width()));
            let (y0, y1) = (word.y0 as u32, (word.y1 as u32).min(img.height()));
            if x1 <= x0 + 2 * text.len() as u32 || y1 <= y0 + 5 {
                continue;
            }
            let mut last = None;
            let mut first = x1;
            let mut largest = (0, 0);
            let mut second = 0;
            for x in x0..x1 {
                if !(y0..y1).any(|y| {
                    let [r, g, b] = img.get_pixel(x, y).0;
                    r as u16 + 2 * g as u16 + (b as u16) < 640
                }) {
                    continue;
                }
                first = first.min(x);
                if let Some(prev) = last {
                    let gap = x - prev - 1;
                    if gap > largest.0 {
                        second = largest.0;
                        largest = (gap, x);
                    } else {
                        second = second.max(gap);
                    }
                }
                last = Some(x);
            }
            let Some(end) = last else { continue };
            let (gap, right) = largest;
            let step = (end - first + 1) as f32 / (text.len() + 1) as f32;
            if gap < 4 || gap < second * 2 || (gap as f32) < 0.80 * step || (gap as f32) < 0.20 * (y1 - y0) as f32 {
                continue;
            }
            let cut = ((right as f32 - gap as f32 / 2. - first as f32) / step - 0.5).round() as usize;
            if cut < 3 || cut > text.len() - 3 || !dict.contains(&text[..cut]) || !dict.contains(&text[cut..]) {
                continue;
            }
            let mut tail = word.clone();
            tail.text = text[cut..].to_string();
            tail.x0 = right as f32;
            line.words[j].text.truncate(cut);
            line.words[j].x1 = (right - gap) as f32;
            line.words.insert(j + 1, tail);
            n += 1;
        }
    }
    n
}

/// A fold can turn the decimal point into a digit with high confidence.
/// Only flag an outlier between several nearby right-aligned amounts. An
/// integer can be legitimate, so never insert a separator or change digits.
pub fn flag_amount_columns(page: &mut PageText) {
    let mut flags = Vec::new();
    for (i, line) in page.lines.iter().enumerate() {
        for (j, w) in line.words.iter().enumerate() {
            let text = w.text.trim_matches(['€', '$', '-', '+']);
            if !(3..=8).contains(&text.len()) || !text.bytes().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let h = w.y1 - w.y0;
            if h < 1. {
                continue;
            }
            let mut above = 0;
            let mut below = 0;
            let lo = i.saturating_sub(12);
            let hi = (i + 13).min(page.lines.len());
            for other in &page.lines[lo..hi] {
                if let Some(v) = other.words.iter().find(|v| {
                    let dy = (v.y0 - w.y0).abs();
                    dy > 0.6 * h
                        && dy < 10. * h
                        && (v.x1 - w.x1).abs() < 0.8 * h
                        && (0.55..1.7).contains(&((v.y1 - v.y0) / h))
                        && amount(&v.text)
                }) {
                    if v.y0 < w.y0 {
                        above += 1;
                    } else {
                        below += 1;
                    }
                }
            }
            if above > 0 && below > 0 && above + below >= 4 {
                flags.push((i, j));
            }
        }
    }
    for (i, j) in flags {
        page.lines[i].words[j].check_number = true;
    }
}

pub fn vote(line: &mut Line, others: &[Line]) {
    let context = line.text();
    for w in &mut line.words {
        let mut votes = std::collections::BTreeMap::<&str, (usize, f32)>::new();
        for l in others {
            let Some(v) = l.words.iter().max_by(|a, b| overlap(w, a).total_cmp(&overlap(w, b))) else { continue };
            if overlap(w, v) < 0.48 {
                continue;
            }
            let e = votes.entry(&v.text).or_default();
            e.0 += 1;
            e.1 = e.1.max(v.conf);
        }
        if let Some((&alt, &(_, conf))) =
            votes.iter().find(|(alt, (_, conf))| *conf >= 0.76 && *conf + 0.16 >= w.conf && letter_context(&w.text, alt, &context))
        {
            w.text = alt.to_owned();
            w.conf = conf;
            continue;
        }
        w.check_number = conflict(w, &votes);
        let same = 1 + votes.get(w.text.as_str()).map_or(0, |v| v.0);
        let Some((&text, &(n, conf))) = votes.iter().max_by(|a, b| a.1 .0.cmp(&b.1 .0).then(a.1 .1.total_cmp(&b.1 .1))) else {
            continue;
        };
        let money = amount(text)
            && !amount(&w.text)
            && w.text.contains([',', '.'])
            && w.text.chars().filter(|c| c.is_ascii_digit()).count() >= 2;
        if text != w.text && n >= 2 && ((n > same && conf + 0.03 >= w.conf) || (money && n >= same && conf >= 0.88)) {
            w.text = text.into();
            w.conf = conf;
            w.check_number |= conflict(w, &votes);
        }
    }
}

/// Repeated readings of the same strengthened crop are correlated.
/// Permit a correction only when an original crop independently read it.
/// Never replace already recognized numbers through this fallback.
pub fn check_strokes(line: &mut Line, original: &[Line], strengthened: &[Line]) {
    for w in &mut line.words {
        let mut votes = std::collections::BTreeMap::<&str, (usize, f32)>::new();
        for l in strengthened {
            let Some(v) = l.words.iter().max_by(|a, b| overlap(w, a).total_cmp(&overlap(w, b))) else {
                continue;
            };
            if overlap(w, v) < 0.55 || v.conf < 0.75 {
                continue;
            }
            let e = votes.entry(&v.text).or_default();
            e.0 += 1;
            e.1 = e.1.max(v.conf);
        }
        if w.text.chars().any(|c| c.is_ascii_digit()) {
            w.check_number |= conflict(w, &votes);
            continue;
        }
        if w.conf >= 0.82 {
            continue;
        }
        if let Some((&alt, &(_, confidence))) = votes.iter().find(|(text, (n, conf))| {
            *n >= 2
                && *conf >= 0.92
                && !text.chars().any(|c| c.is_ascii_digit())
                && original.iter().flat_map(|l| &l.words).any(|v| v.text == **text && v.conf >= 0.78 && overlap(w, v) >= 0.55)
        }) {
            w.text = alt.to_owned();
            w.conf = confidence;
        }
    }
}

pub fn fuse(primary: &mut PageText, other: &PageText) -> usize {
    let mut changed = 0;
    for l in &mut primary.lines {
        let candidates: Vec<_> = other.lines.iter().filter(|v| v.y1 >= l.y0 && v.y0 <= l.y1).flat_map(|v| &v.words).collect();
        for w in &mut l.words {
            let Some(v) = candidates.iter().max_by(|a, b| overlap(w, a).total_cmp(&overlap(w, b))) else {
                continue;
            };
            if overlap(w, v) < 0.60 {
                continue;
            }
            if v.text != w.text && v.conf >= 0.85 {
                print::record(w, v, false);
            }
            if w.conf >= 0.97 || v.text == w.text || v.conf < w.conf + 0.08 || v.conf < 0.92 {
                continue;
            }
            if w.text.chars().any(|c| c.is_ascii_digit()) && !(!amount(&w.text) && amount(&v.text)) {
                continue;
            }
            if w.text.chars().count().abs_diff(v.text.chars().count()) > 1 {
                continue;
            }
            w.text.clone_from(&v.text);
            w.conf = v.conf;
            w.check_number |= v.check_number;
            changed += 1;
        }
    }
    changed
}

pub fn correct(t: &mut PageText, rules: &str) {
    if rules.is_empty() {
        return;
    }
    let map: std::collections::HashMap<&str, &str> = rules
        .lines()
        .filter_map(|s| s.split_once("=>").or_else(|| s.split_once('=')))
        .map(|(a, b)| (a.trim(), b.trim()))
        .filter(|(a, b)| !a.is_empty() && !b.is_empty())
        .collect();
    for w in t.lines.iter_mut().flat_map(|l| &mut l.words) {
        // As written, or without the punctuation around it.
        let core = w.text.trim_matches(|c: char| !c.is_alphanumeric());
        let fixed = match (map.get(w.text.as_str()), map.get(core)) {
            (Some(right), _) => right.to_string(),
            (_, Some(right)) => w.text.replacen(core, right, 1),
            _ => continue,
        };
        w.text = fixed;
        w.check_number = false;
    }
}

/// Tighten horizontal word bounds within neighbouring midpoints. A shared
/// baseline is retained so PDF readers do not break a line into fragments.
pub fn align_words(img: &RgbImage, text: &mut PageText) {
    let g = imageops::grayscale(img);
    let threshold = ocr::otsu(&g).clamp(95, 200);
    for line in &mut text.lines {
        if line.vertical != 0 {
            continue;
        }
        let old = line.words.clone();
        let height = line.height().max(1.);
        for (i, w) in line.words.iter_mut().enumerate() {
            let left = if i == 0 { 0. } else { (old[i - 1].x1 + w.x0) * 0.5 };
            let right = old.get(i + 1).map_or(img.width() as f32, |v| (w.x1 + v.x0) * 0.5);
            let x0 = left.max(w.x0 - height * 0.14).max(0.) as u32;
            let x1 = right.min(w.x1 + height * 0.14).ceil().min(img.width() as f32) as u32;
            let top = w.y0.max(0.) as u32;
            let bottom = w.y1.min(img.height() as f32) as u32;
            let ink = |x: &u32| (top..bottom).any(|y| g.get_pixel(*x, y).0[0] <= threshold);
            if let (Some(a), Some(b)) = ((x0..x1).find(ink), (x0..x1).rfind(ink)) {
                if (b + 1 - a) as f32 > 0.62 * (w.x1 - w.x0) {
                    w.x0 = a as f32;
                    w.x1 = (b + 1) as f32;
                }
            }
        }
    }
}

/// Split parallel prose columns only with repeated, wide, aligned gutters.
/// Short or numeric rows belong to the separate table analyser.
pub fn reading_order(t: &mut PageText) {
    if t.lines.len() < 5 {
        return;
    }
    let width = t.width as f32;
    let mut best = (0, 0., 0, 0);
    for k in 8..=12 {
        let x = width * k as f32 / 20.;
        let mut start = 0;
        for (i, line) in t.lines.iter().enumerate() {
            if line.vertical != 0 {
                start = i + 1;
                continue;
            }
            let split = line.words.partition_point(|w| w.x1 < x);
            let prose =
                |ws: &[ocr::Word]| ws.len() >= 3 && ws.iter().filter(|w| w.text.chars().any(|c| c.is_alphabetic())).count() >= 3;
            if split == 0
                || split >= line.words.len()
                || line.words[split].x0 < x
                || line.words[split].x0 - line.words[split - 1].x1 < line.height() * 1.7
                || !prose(&line.words[..split])
                || !prose(&line.words[split..])
            {
                start = i + 1;
                continue;
            }
            if i + 1 - start > best.0 {
                best = (i + 1 - start, x, start, i + 1);
            }
        }
    }
    let (n, x, a, b) = best;
    if n < 5 {
        return;
    }
    let mut left = Vec::new();
    let mut right = Vec::new();
    for mut l in t.lines.drain(a..b) {
        let mut r = l.clone();
        r.words = l.words.split_off(l.words.partition_point(|w| w.x1 < x));
        l.x1 = l.words.last().unwrap().x1;
        r.x0 = r.words[0].x0;
        left.push(l);
        right.push(r);
    }
    t.lines.splice(a..a, left.into_iter().chain(right));
}

/// On short landscape snippets, the centre crop used for orientation often
/// contains only part of one line. Validate the predicted rotation with two
/// small OCR probes before committing it.
pub fn confirm_rotation(m: &ocr::Models, img: &RgbImage, deg: u32) -> bool {
    let s = (910. / img.width().max(img.height()) as f32).min(1.);
    let small = imageops::resize(
        img,
        (img.width() as f32 * s).max(1.) as u32,
        (img.height() as f32 * s).max(1.) as u32,
        imageops::FilterType::Triangle,
    );
    let params = ocr::OcrParams { thorough: false, ..Default::default() };
    let evidence = |pic: &RgbImage| {
        m.recognize_page(pic, &params)
            .map(|p| {
                p.lines
                    .iter()
                    .flat_map(|l| &l.words)
                    .map(|w| {
                        let chars = w.text.chars().filter(|c| c.is_alphanumeric()).count().min(12);
                        chars as f32 * (w.conf - 0.45).max(0.).powi(2)
                    })
                    .sum::<f32>()
            })
            .unwrap_or(0.)
    };
    let straight = evidence(&small);
    let rotated = evidence(&ocr::rotate_quarter(&small, deg));
    rotated > straight * 1.1 || (straight < 0.7 && rotated < 0.7 && deg != 180)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ocr::Word;

    #[test]
    fn corrections_of_the_task() {
        let words = ["Rechnnug,", "Rechnnug", "(Muller)", "a=b"].map(|t| ocr::Word { text: t.into(), ..Default::default() }).to_vec();
        let mut t = PageText { lines: vec![ocr::Line { words, ..Default::default() }], ..Default::default() };
        correct(&mut t, "Rechnnug = Rechnung\nMuller => Müller\n\n= x\n");
        let words: Vec<&str> = t.lines[0].words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(words, ["Rechnung,", "Rechnung", "(Müller)", "a=b"]);
    }

    /// An A4 page at 150 dpi with rows that look like print, moved down by `shift` mm at `x` (0 to 1).
    pub(crate) fn printed_page(shift: impl Fn(f32) -> f32) -> RgbImage {
        printed(|x, _| shift(x))
    }

    fn printed(shift: impl Fn(f32, f32) -> f32) -> RgbImage {
        let (w, h) = (1240u32, 1754u32);
        let mut img = RgbImage::from_pixel(w, h, Rgb([255; 3]));
        for x in 120..1120 {
            for row in 0..38i64 {
                let down = (shift(x as f32 / w as f32, row as f32 / 38.) * 150. / 25.4).round() as i64;
                let letter = (x as i64 / 11 * 7919 + row * 104_729) % 97;
                if letter % 5 == 0 || x % 11 > 7 {
                    continue;
                }
                let top = 130 + row * 40 - if letter % 3 == 0 { 7 } else { 0 };
                for y in top..130 + row * 40 + 13 {
                    img.put_pixel(x, (y + down) as u32, Rgb([30; 3]));
                }
            }
        }
        img
    }

    #[test]
    fn only_bent_lines_count_as_bent() {
        let bend = |shift: &dyn Fn(f32) -> f32| line_bend(&printed_page(shift), 150.).unwrap();
        assert_eq!(bend(&|_| 0.), 0.);
        assert!(bend(&|x| x * 3.) < 0.2, "a slanting line is straight");
        for mm in [3., 6.] {
            assert!(bend(&|x| mm * (x * std::f32::consts::PI).sin()) > 0.5, "arch of {mm} mm");
            assert!(bend(&|x| mm * (-5. * x).exp()) > 0.3, "book of {mm} mm");
        }
        let part = printed(|x, y| if y > 0.6 { 3. * (x * std::f32::consts::PI).sin() } else { 0. });
        assert!(line_bend(&part, 150.).unwrap() > 0.5, "only the lower part is bent");
        let fan = printed(|x, y| (x - 0.5) * 210. * (2. - 4. * y).to_radians().tan());
        assert!(line_bend(&fan, 150.).unwrap() > 0.8, "lines fan out");
        assert_eq!(line_bend(&RgbImage::from_pixel(1240, 1754, Rgb([255; 3])), 150.), None);
        assert_eq!(line_bend(&RgbImage::from_pixel(9, 3, Rgb([0; 3])), 150.), None);
    }

    #[test]
    fn pages_keep_the_size_of_their_sheet() {
        let a4 = (8.268, 11.693);
        let with_print = |w: u32, h: u32, print: [u32; 4]| {
            RgbImage::from_fn(w, h, |x, y| Rgb([if (print[0]..print[2]).contains(&x) && (print[1]..print[3]).contains(&y) { 20 } else { 250 }; 3]))
        };
        let count = |img: &RgbImage| img.pixels().filter(|p| p[0] == 20).count();
        // Larger, smaller, off centre, a scan 3 mm short: always A4 without any loss.
        for (w, h, print, paper) in [
            (1300, 1800, [100, 100, 1200, 1700], a4),
            (1200, 1740, [5, 5, 1195, 1735], a4),
            (1290, 1754, [55, 10, 1290, 1754], a4),
            (1224, 1732, [100, 100, 1100, 1600], (8.16, 11.55)),
            (1754, 1240, [10, 10, 1700, 1200], (11.693, 8.268)),
        ] {
            let (img, mut dpi) = (with_print(w, h, print), 150.);
            let page = fit_paper(img.clone(), &mut dpi, paper);
            assert_eq!((page.dimensions(), dpi), (if w < h { (1240, 1754) } else { (1754, 1240) }, 150.));
            assert_eq!(count(&page), count(&img));
            assert!(page.pixels().all(|p| p[0] == 20 || p[0] == 250), "the margin has the colour of the paper");
        }
        // Print from edge to edge of a larger picture: reduced, not cut off.
        let (img, mut dpi) = (RgbImage::from_fn(1300, 1800, |x, y| Rgb([if (x / 10 + y / 10) % 2 == 0 { 20 } else { 250 }; 3])), 150.);
        let page = fit_paper(img.clone(), &mut dpi, a4);
        assert_eq!(count(&page), count(&img));
        assert!((page.width() as f32 / dpi - a4.0).abs() < 0.02 && (page.height() as f32 / dpi - a4.1).abs() < 0.02);
        // A little too wide by a bar from edge to edge: hardly reduced, the white border goes.
        let (img, mut dpi) = (with_print(1380, 1894, [69, 200, 1312, 260]), 150.);
        let page = fit_paper(img.clone(), &mut dpi, a4);
        assert_eq!((count(&page), page.width()), (count(&img), 1243));
        assert!((150.0..151.).contains(&dpi));
        // Pencil in the margin is not cut off either.
        let mut img = with_print(1302, 1800, [900, 100, 1302, 1700]);
        (300..340).for_each(|y| (20..60).for_each(|x| img.put_pixel(x, y, Rgb([185; 3]))));
        let mut dpi = 150.;
        let page = fit_paper(img, &mut dpi, a4);
        assert_eq!(page.pixels().filter(|p| p[0] == 185).count(), 1600);
        // Coloured paper is continued in its colour.
        let mut dpi = 150.;
        let page = fit_paper(RgbImage::from_pixel(1210, 1725, Rgb([250, 235, 140])), &mut dpi, a4);
        assert_eq!((page.dimensions(), dpi), ((1240, 1754), 150.));
        assert!(page.pixels().all(|p| p.0 == [250, 235, 140]));
        // Receipts and other sheets keep their own size.
        let (img, mut dpi) = (with_print(480, 1210, [20, 20, 400, 1100]), 150.);
        assert_eq!(fit_paper(img, &mut dpi, (3.15, 8.)).dimensions(), (473, 1200));
        assert_eq!(photo_dpi(2256, 3142).map(f32::round), Some(271.), "nearly A4");
        assert_eq!(photo_dpi(3300, 2550).map(f32::round), Some(300.), "Letter, lying");
        assert_eq!((photo_dpi(1000, 3000), photo_dpi(2000, 2000)), (None, None));
        let mm = |w: f32, h: f32| (w / 25.4, h / 25.4);
        for (picture, sheet, tilt, scanner) in [
            (mm(210., 297.), mm(148., 210.), 0.035, true),  // A5, torn a little askew
            (mm(216., 297.), mm(100., 150.), 0., true),     // a print on the glass
            (mm(210., 297.), mm(191., 266.), 0.02, false),  // a photo of A4 in a PDF
            (mm(229., 305.), mm(160., 226.), 0., false),    // a phone that writes 300 dpi
            (mm(210., 297.), mm(148., 210.), 0.2, false),   // seen at an angle
        ] {
            assert_eq!(from_scanner(picture, sheet, tilt), scanner, "{picture:?} {sheet:?}");
        }
        assert_eq!(usual_sheet((8.5, 11.)), Some((8.5, 11.)));
        assert_eq!(usual_sheet((8.27, 11.03)), None, "a photo in the format 4:3");
    }

    #[test]
    fn embedded_thumbnail_is_not_the_main_jpeg() {
        let mut bytes = vec![255, 216, 255, 225, 0, 6, 255, 216, 255, 217, 255, 218, 0, 2];
        bytes.extend([0u8; 32767]);
        bytes.push(255);
        assert!(!has_jpeg_end(std::io::Cursor::new(&bytes)).unwrap());
        bytes.extend([217, 0]);
        assert!(has_jpeg_end(std::io::Cursor::new(&bytes)).unwrap());
    }

    #[test]
    fn clustered_bands_preserve_crossings_and_shaded_columns() {
        let mut pic = RgbImage::from_fn(720, 550, |x, y| match x {
            100..=121 if y == 80 => Rgb([25; 3]),
            100..=121 if y == 120 => Rgb([115, 160, 222]),
            100..=105 | 112..=119 => Rgb([207; 3]),
            106..=111 => Rgb([245; 3]),
            310..=327 => Rgb([204; 3]),
            350..=355 | 361..=367 if (18..530).contains(&y) => Rgb([210; 3]),
            356..=360 if (18..530).contains(&y) => Rgb([246; 3]),
            _ => Rgb([255; 3]),
        });
        let before = pic.clone();
        assert_eq!(repair_bands(&mut pic, 50), 1);
        for (x, y, p) in pic.enumerate_pixels() {
            if (100..120).contains(&x) && y != 80 && y != 120 {
                assert_eq!(p.0, [255; 3]);
            } else {
                assert_eq!(p, before.get_pixel(x, y));
            }
        }
    }

    #[test]
    fn strongly_tilted_slip() {
        let mut pic = RgbImage::from_pixel(1000, 700, Rgb([255; 3]));
        for x in 35..382 {
            if x % 13 < 9 {
                for r in 0..15 {
                    for t in 0..5 {
                        pic.put_pixel(x, 35 + r * 32 + 3 * x / 10 + t, Rgb([26; 3]));
                    }
                }
            }
        }
        let angle = skew(&pic);
        assert!((angle - 16.7).abs() < 0.16, "{angle}");
    }

    #[test]
    fn flags_missing_decimal_without_guessing() {
        let mut page = PageText::default();
        for (i, value) in ["1234", "1.99", "3.49", "6149", "0.35", "1.29"].iter().enumerate() {
            let y = i as f32 * 20.;
            let mut line = row(&format!("123 {value}"));
            for (j, w) in line.words.iter_mut().enumerate() {
                w.y0 = y;
                w.y1 = y + 14.;
                w.x1 = 55. + j as f32 * 140.;
            }
            page.lines.push(line);
        }
        let text = page.plain_text();
        flag_amount_columns(&mut page);
        assert!(page.lines[3].words[1].check_number);
        assert_eq!(page.lines.iter().flat_map(|l| &l.words).filter(|w| w.check_number).count(), 1);
        assert_eq!(page.plain_text(), text);
    }

    #[test]
    fn decimal_fragments_require_a_separator_and_column() {
        let mut page = PageText::default();
        for (i, s) in ["6,50", "2, 35", "32 ,00", "6 00", "9,50", "2, 31", "2. 35"].iter().enumerate() {
            let mut l = row(s);
            for (j, w) in l.words.iter_mut().enumerate() {
                w.y0 = 20. * i as f32;
                w.y1 = w.y0 + 14.;
                if s.contains(' ') && j == 0 {
                    w.x1 = 9.;
                }
                if j == 1 {
                    w.x0 = 12.;
                    w.x1 = 22.;
                    w.conf = 0.7;
                    w.check_number = true;
                }
                if i == 5 && j == 1 {
                    w.x0 = 31.;
                    w.x1 = 42.;
                }
            }
            page.lines.push(l);
        }
        assert_eq!(join_amounts(&mut page), 2);
        assert_eq!(page.lines[1].text(), "2,35");
        assert!(page.lines[1].words[0].check_number);
        assert_eq!(page.lines[1].words[0].conf, 0.7);
        assert_eq!(page.lines[2].text(), "32,00");
        assert_eq!(page.lines[3].text(), "6 00");
        assert_eq!(page.lines[5].text(), "2, 31");
        assert_eq!(page.lines[6].text(), "2. 35");
    }

    #[test]
    fn ambiguous_three_part_numbers_stay_separate() {
        let mut line = row("1, 23 ,45");
        for (i, w) in line.words.iter_mut().enumerate() {
            w.x0 = i as f32 * 7.;
            w.x1 = w.x0 + 6.;
        }
        let mut refs = vec![row("0,25"), row("1,50")];
        for (i, r) in refs.iter_mut().enumerate() {
            r.words[0].y0 = 20. + i as f32 * 20.;
            r.words[0].y1 = r.words[0].y0 + 10.;
        }
        refs.insert(0, line);
        let mut page = PageText { lines: refs, ..Default::default() };
        assert_eq!(join_amounts(&mut page), 0);
        assert_eq!(page.lines[0].text(), "1, 23 ,45");
    }

    #[test]
    fn receipt_arc_needs_a_consistent_trend() {
        for drift in [-9f64, 0., 9.] {
            let mut img = RgbImage::from_pixel(440, 1760, Rgb([255; 3]));
            for y in (70..1690).step_by(30) {
                let a = (2. + drift * (y as f64 / 1760. - 0.5)).to_radians();
                for x in 40..400 {
                    if x % 14 < 10 {
                        let k = (y as f64 + (x as f64 - 220.) * a.tan()).round() as u32;
                        for t in 0..8 {
                            img.put_pixel(x, k + t, Rgb([33; 3]));
                        }
                    }
                }
            }
            if drift == 0. {
                assert!(straighten_receipt(&img).is_none());
                continue;
            }
            let (flat, top, bottom) = straighten_receipt(&img).unwrap();
            assert!((bottom - top - drift).abs() < 0.6);
            assert!(receipt_angles(&flat).is_none());
            let ink = |i: &RgbImage| i.pixels().filter(|p| p[0] < 128).count() as f32;
            assert!((0.95..1.05).contains(&(ink(&flat) / ink(&img))));
        }
    }

    fn row(text: &str) -> Line {
        let words = text
            .split_whitespace()
            .enumerate()
            .map(|(i, s)| {
                let x = (i * 30 + if i >= 3 { 70 } else { 0 }) as f32;
                Word { text: s.into(), x0: x, x1: x + 22., y1: 10., conf: 0.93, ..Default::default() }
            })
            .collect();
        Line { words, y1: 10., x1: 250., ..Default::default() }
    }

    #[test]
    fn rejects_corrupted_pdf_layer() {
        assert!(plausible_text("Die Rechnung wurde bereits bezahlt."));
        assert!(!plausible_text("A B C D E F G H I J K L M N O P Q R S T U V W X"));
        assert!(!plausible_text("Rechnung mit kaputten Zeichen \u{fffd}\u{fffd}"));
    }

    #[test]
    fn shadow_contrast_and_colour() {
        let mut pic = RgbImage::from_fn(540, 370, |x, y| {
            if (90..320).contains(&x) && (64..256).contains(&y) {
                Rgb([183; 3])
            } else if x < 35 {
                Rgb([12, 36, 208])
            } else {
                Rgb([(255 - x / 12) as u8; 3])
            }
        });
        assert!(!photo(&pic));
        level(&mut pic, 150.);
        assert_eq!(pic.get_pixel(175, 160).0, [183; 3]);
        assert_eq!(pic.get_pixel(13, 80).0, [12, 36, 208]);
        assert!(pic.get_pixel(455, 300)[0] > 249);
        let mut crease = RgbImage::from_fn(540, 370, |x, y| {
            let d = (y as f32 - 180. - 0.02 * x as f32) / 41.;
            Rgb([(255. - 80. * (-d * d).exp()) as u8; 3])
        });
        level(&mut crease, 150.);
        let shadow: u32 = (60..490).map(|x| crease.get_pixel(x, 180 + x / 50)[0] as u32).sum();
        assert!(shadow / 430 > 228, "{}", shadow / 430);
        let mut faded = RgbImage::from_pixel(120, 160, Rgb([245; 3]));
        for x in 20..80 {
            for y in 40..49 {
                faded.put_pixel(x, y, Rgb([179; 3]));
            }
        }
        level(&mut faded, 150.);
        assert!(faded.get_pixel(23, 43)[0] < 120);
        assert!(photo(&RgbImage::from_pixel(50, 50, Rgb([196, 78, 10]))));
    }

    /// A punch hole on a dark lid used to get a grey square around it.
    /// A photo with the upper part of the sheet in a deep shadow, and what only looks like it.
    #[test]
    fn deep_shadows_become_paper() {
        type Tone<'a> = &'a dyn Fn(u32, u32) -> f32;
        let grain = |x: u32, y: u32| ((x * 7919 + y * 104_729) % 5) as f32;
        let page = |light: [f32; 3], tone: Tone| RgbImage::from_fn(1240, 1754, |x, y| Rgb(light.map(|l| (l * (tone(x, y) + grain(x, y))) as u8)));
        let white = [1.; 3];
        let ink = |x: u32, y: u32| y > 60 && (120..900).contains(&x) && y % 50 < 14 && x % 20 < 6;
        let ramp = |deepest: f32, long: f32, y: u32| deepest + (222. - deepest) * (y as f32 / long).min(1.);
        for (deepest, long, bar) in [(90., 1754., 0), (110., 1754., 0), (132., 1754., 0), (100., 600., 0), (95., 1000., 60)] {
            let black = |x: u32, y: u32| (200..200 + bar).contains(&y) && (100..1100).contains(&x);
            let mut img = page(white, &|x, y| if ink(x, y) || black(x, y) { ramp(deepest, long, y) / 5. } else { ramp(deepest, long, y) });
            level_photo(&mut img, 150.);
            let near = |x: u32, y: u32| (170..230 + bar).contains(&y) && bar > 0 && (70..1130).contains(&x);
            let left = img.enumerate_pixels().filter(|(x, y, p)| !ink(*x, *y) && !near(*x, *y) && p[0] < 235).count();
            assert!(left < 1240 * 1754 / 300, "{deepest} {long} {bar}: {left} grey");
            assert!(img.enumerate_pixels().filter(|(x, y, _)| ink(*x, *y)).all(|(.., p)| p[0] < 110), "{deepest}: print stays");
        }
        // A field in the shadow stays while the paper around it becomes white.
        let field = |x: u32, y: u32| (400..900).contains(&x) && (200..420).contains(&y);
        let mut img = page(white, &|x, y| ramp(105., 1400., y) * if field(x, y) { 0.78 } else { 1. });
        level_photo(&mut img, 150.);
        assert!(img.get_pixel(650, 300)[0] < 125 && img.get_pixel(200, 300)[0] > 240, "{:?} {:?}", img.get_pixel(650, 300), img.get_pixel(200, 300));

        // Lightly tinted boxes at the edge of the sheet and a small one inside.
        type Area = (std::ops::Range<u32>, std::ops::Range<u32>);
        let boxes: [(f32, f32, Area); 4] = [
            (0.9, 1000., (0..300, 0..130)),
            (0.88, 1000., (0..600, 0..600)),
            (0.92, 1000., (0..1240, 0..130)),
            (0.88, 1300., (500..584, 200..263)),
        ];
        for (tint, long, (across, down)) in boxes {
            let mut img = page(white, &|x, y| ramp(105., long, y) * if across.contains(&x) && down.contains(&y) { tint } else { 1. });
            let (x, y) = ((across.start + across.end) / 2, (down.start + down.end) / 2);
            let old = *img.get_pixel(x, y);
            level_photo(&mut img, 150.);
            assert!(img.get_pixel(x, y)[0].abs_diff(old[0]) < 12, "{tint} {across:?}: {old:?} {:?}", img.get_pixel(x, y));
        }

        let lid = |_: u32, y: u32| if y < 150 { 120. } else { 230. };
        let picture = |x: u32, y: u32| if y < 500 { 95. + ((x / 40 * 37 + y / 40 * 53) % 44) as f32 } else { 230. };
        let inside = |x: u32, y: u32| if (400..800).contains(&x) && (600..900).contains(&y) { 125. } else { 230. };
        let clouds = |x: u32, y: u32| 105. + 22. * (x as f32 / 90.).sin() * (y as f32 / 70.).cos() + (y as f32 - 300.).max(0.) / 2.;
        let banner = |x: u32, y: u32| if y % 30 < 15 && (60..150).contains(&y) && (120..700).contains(&x) && x % 12 < 2 { 245. } else { ramp(95., 450., y) };
        let warm = |_: u32, y: u32| ramp(95., 1000., y);
        let sky = |_: u32, y: u32| if y < 500 { 90. + y as f32 / 5. } else { 226. };
        let cases: [(&str, [f32; 3], Tone, _); 7] = [
            ("sky", white, &sky, 0..220),
            ("lid", white, &lid, 0..120),
            ("picture", white, &picture, 0..460),
            ("field", white, &inside, 640..860),
            ("clouds", white, &clouds, 0..300),
            ("banner", white, &banner, 60..150),
            ("warm light", [1., 0.93, 0.84], &warm, 0..300),
        ];
        for (name, light, tone, part) in cases {
            let old = page(light, tone);
            let mut img = old.clone();
            level_photo(&mut img, 150.);
            let same = (450..750).flat_map(|x| part.clone().map(move |y| (x, y))).filter(|(x, y)| img.get_pixel(*x, *y) == old.get_pixel(*x, *y)).count();
            assert!(same * 100 >= 300 * part.len() * 97, "{name}: {same} of {}", 300 * part.len());
        }
        // Blue light in the shadow only: no patchwork of white and grey.
        let old = RgbImage::from_fn(1240, 1754, |x, y| {
            let (t, blue) = (ramp(100., 1100., y) + grain(x, y), (1. - y as f32 / 1100.).max(0.));
            Rgb([t * (1. - 0.15 * blue), t, t * (1. + 0.12 * blue)].map(|v| v as u8))
        });
        let mut img = old.clone();
        level_photo(&mut img, 150.);
        assert!((0..1240).all(|x| (0..250).all(|y| img.get_pixel(x, y) == old.get_pixel(x, y))), "blue shadow");
        // From the scanner nothing of this is a shadow.
        let old = page(white, &warm);
        let mut img = old.clone();
        level(&mut img, 150.);
        assert_eq!(img.get_pixel(600, 100), old.get_pixel(600, 100));
    }

    #[test]
    fn level_leaves_no_square_around_a_dark_spot() {
        let inside = |x: u32, y: u32| (x as f32 - 141.).hypot(y as f32 - 260.) <= 36.;
        for shift in [0, 13, 29] {
            let mut img = RgbImage::from_fn(700, 700, |x, y| Rgb([if inside(x + shift, y + shift) { 58 } else { 210 }; 3]));
            level(&mut img, 300.);
            for (x, y, p) in img.enumerate_pixels() {
                let want = if inside(x + shift, y + shift) { 0..=90 } else { 250..=255 };
                assert!(want.contains(&p[0]), "{x} {y}: {}", p[0]);
            }
        }
    }

    #[test]
    fn invented_letters_are_left_out() {
        let line = |y: f32, h: f32, words: &[(&str, f32)]| Line {
            words: words.iter().map(|(t, c)| Word { text: t.to_string(), conf: *c, y0: y, y1: y + h, ..Default::default() }).collect(),
            y0: y,
            y1: y + h,
            ..Default::default()
        };
        let mut page = PageText::default();
        page.lines.push(line(100., 45., &[("Die", 0.99), ("Miete", 0.97), ("beträgt", 0.55), ("85", 0.99)]));
        // A second box on the same line: print from the back.
        page.lines[0].words.extend(line(98., 60., &[("aos", 0.43), ("eo", 0.33)]).words);
        page.lines.push(line(200., 45., &[("7", 0.65)]));
        page.lines.push(line(300., 45., &[("Unterschrift", 0.7)]));
        page.lines.push(line(400., 40., &[("SEE", 0.7)]));
        page.lines.push(line(500., 10., &[("P", 0.85)]));
        // Handwriting in a form, a word from the correction list, foreign letters, sideways print.
        page.lines.push(line(600., 60., &[("14.03.2024", 0.4)]));
        page.lines.push(line(700., 60., &[("Mueller", 0.55)]));
        page.lines.push(line(800., 60., &[("Kato", 0.3)]));
        page.lines.push(line(900., 45., &[("um", 0.5)]));
        page.lines[8].words[0].foreign = true;
        page.lines.push(Line { vertical: 1, ..line(950., 10., &[("I", 0.8)]) });
        let before = page.mean_confidence();
        assert_eq!(drop_noise(&mut page, |w| w == "Kato"), 4);
        let left: Vec<String> = page.lines.iter().map(|l| l.text()).collect();
        assert_eq!(left, ["Die Miete beträgt 85", "7", "Unterschrift", "14.03.2024", "Mueller", "Kato", "um", "I"]);
        assert!((page.mean_confidence() - before).abs() < 1e-4, "a badly read page is still held back");
        // Handwriting only: better a poor text than none.
        let mut hand = PageText { lines: vec![line(0., 60., &[("Libe", 0.5), ("Oma", 0.4)])], ..Default::default() };
        assert_eq!(drop_noise(&mut hand, |_| false), 0);
        assert_eq!(hand.lines.len(), 1);
    }

    /// A white page with one word per line; every word is printed as strokes of its tone.
    fn page_in_tones(words: &[(&str, f32, u8)]) -> (PageText, RgbImage) {
        let mut img = RgbImage::from_pixel(600, 60 * words.len() as u32 + 60, Rgb([253; 3]));
        let mut t = PageText { width: 600, height: img.height(), ..Default::default() };
        for (i, (text, conf, tone)) in words.iter().enumerate() {
            let y = 40 + 60 * i as u32;
            for x in (100..300).filter(|x| x % 12 < 4) {
                (y + 8..y + 32).for_each(|y| img.put_pixel(x, y, Rgb([*tone; 3])));
            }
            let (y0, y1) = (y as f32, y as f32 + 40.);
            let w = Word { text: text.to_string(), conf: *conf, x0: 96., x1: 304., y0, y1, ..Default::default() };
            t.lines.push(Line { words: vec![w], x0: 96., x1: 304., y0, y1, ..Default::default() });
        }
        (t, img)
    }

    #[test]
    fn words_nobody_can_see_are_left_out() {
        let mut words = vec![("print", 0.99, 40); 9];
        // From a shadow: figures and a dictionary word; the last one is mirrored print. Real: pencil, a pale stamp, a sure one.
        words.extend([("2.538", 0.49, 236), ("Aber", 0.37, 248), ("·", 0.8, 253), ("14.03.2024", 0.4, 170), ("Kopie", 0.6, 195), ("hell", 0.97, 236), ("ollaH", 0.95, 236)]);
        let (mut t, img) = page_in_tones(&words);
        assert_eq!(drop_unseen(&mut t, &img), 3);
        let left: Vec<String> = t.lines[9..].iter().map(|l| l.text()).collect();
        assert_eq!(left, ["·", "14.03.2024", "Kopie", "hell"]);
        assert_eq!(t.left_out, [0.49, 0.37, 0.95], "the certainty of the page still counts them");
        // Light print on a dark bar is there to see.
        let (mut t, mut img) = page_in_tones(&[("print", 0.99, 40); 10]);
        for (x, y) in (90..310).flat_map(|x| (580..620).map(move |y| (x, y))) {
            img.put_pixel(x, y, Rgb([if x % 12 < 4 { 250 } else { 60 }; 3]));
        }
        t.lines[9].words[0].conf = 0.5;
        assert_eq!(drop_unseen(&mut t, &img), 0);
        // A small black mark read as a letter in a much wider box, on a pure white page.
        let (mut t, _) = page_in_tones(&[("print", 0.99, 40); 11]);
        let mut img = page_in_tones(&[("print", 0.99, 40); 9]).1;
        let below = img.height();
        img = RgbImage::from_fn(600, below + 120, |x, y| {
            let ink = y < below - 20 && x < 600 && img.get_pixel(x, y).0[0] < 100;
            let minus = (598..602).contains(&y) && (150..162).contains(&x);
            let stop = (660..665).contains(&y) && (150..155).contains(&x);
            Rgb([if ink || minus || stop { 20 } else { 255 }; 3])
        });
        (t.lines[9].words[0].text, t.lines[9].words[0].conf) = ("1".into(), 0.9);
        (t.lines[10].words[0].text, t.lines[10].words[0].conf) = ("i".into(), 0.9);
        assert_eq!(drop_unseen(&mut t, &img), 0);
        // The box of a "1" just misses its print.
        t.lines[9].words[0].x0 = 163.;
        t.lines[9].words[0].x1 = 170.;
        let row = &t.lines[9].words[0];
        assert_eq!((contrast(&img, row), row.y1 - row.y0 > 8.), (0., true));
        assert_eq!(drop_unseen(&mut t, &img), 0);
        // Too little print to know what is usual.
        let (mut t, img) = page_in_tones(&[("print", 0.99, 40), ("2.538", 0.49, 236)]);
        assert_eq!(drop_unseen(&mut t, &img), 0);
    }

    #[test]
    fn the_space_after_a_section_sign_is_seen() {
        let page = |text: &str, strips: &[(u32, u32)]| {
            let mut img = RgbImage::from_pixel(300, 80, Rgb([250; 3]));
            for (x, y) in strips.iter().flat_map(|s| s.0..s.1).flat_map(|x| (28..52).map(move |y| (x, y))) {
                img.put_pixel(x, y, Rgb([30; 3]));
            }
            let end = strips.last().unwrap().1 as f32;
            let w = Word { text: text.into(), conf: 0.95, x0: 48., x1: end + 2., y0: 20., y1: 60., ..Default::default() };
            (PageText { lines: vec![Line { words: vec![w], ..Default::default() }], ..Default::default() }, img)
        };
        let read = |text: &str, strips: &[(u32, u32)]| {
            let (mut t, img) = page(text, strips);
            space_after_section_sign(&mut t, &img);
            t.lines[0].text()
        };
        assert_eq!(read("§3", &[(50, 62), (72, 83)]), "§ 3");
        assert_eq!(read("§14", &[(50, 62), (69, 72), (77, 88)]), "§14", "printed without a space, with a thin 1");
        assert_eq!(read("§1", &[(50, 62), (72, 75)]), "§ 1");
        assert_eq!(read("§14", &[(50, 62), (70, 73), (78, 89)]), "§14", "0.67 widths: wide only because of the 1");
        assert_eq!(read("§4", &[(50, 62), (70, 81)]), "§ 4");
        assert_eq!(read("§§12", &[(50, 62), (65, 77), (88, 91), (96, 107)]), "§§ 12");
        assert_eq!(read("(§3", &[(50, 53), (56, 68), (78, 89)]), "(§ 3");
        assert_eq!(read("(§3", &[(50, 65), (75, 86)]), "(§3", "the bracket touches the sign");
        assert_eq!(read("A3", &[(50, 62), (72, 83)]), "A3");
        // The end of the word before is not the sign.
        assert_eq!(read("§3", &[(38, 45), (55, 67), (70, 81)]), "§3");
    }

    #[test]
    fn old_style_zeros_are_figures() {
        for (read, want) in [("2o26", "2026"), ("85,0o", "85,00"), ("o0667", "00667"), ("1oo,5", "1oo,5"), ("20o", "20o"), ("1o", "1o"), ("so", "so"), ("A4o1", "A4o1"), ("2026", "2026")] {
            let word = Word { text: read.into(), ..Default::default() };
            let mut t = PageText { lines: vec![Line { words: vec![word], ..Default::default() }], ..Default::default() };
            round_zeros(&mut t);
            assert_eq!(t.lines[0].words[0].text, want);
        }
    }

    #[test]
    fn straighten_preserves_margins() {
        let mut pic = RgbImage::from_pixel(760, 580, Rgb([255; 3]));
        for x in 45..700 {
            if x % 19 < 12 {
                for r in 0..10 {
                    for t in 0..6 {
                        pic.put_pixel(x, 35 + r * 42 + x / 8 + t, Rgb([22; 3]));
                    }
                }
            }
        }
        let angle = skew(&pic);
        assert!((angle - 7.125).abs() < 0.12, "{angle}");
        pic.put_pixel(1, 1, Rgb([0; 3]));
        let flat = rotate(&pic, angle);
        assert!(flat.width() > pic.width());
        assert!(skew(&flat).abs() < 0.18);
        assert_eq!(skew(&RgbImage::from_pixel(250, 220, Rgb([255; 3]))), 0.);
    }

    #[test]
    fn require_evidence_for_numbers() {
        let mut l = row("M0 - FR 8:00");
        vote(&mut l, &[row("MO - FR 8:00")]);
        assert_eq!(l.words[0].text, "MO");
        let mut l = row("M0 - FR 8:00");
        vote(&mut l, &[]);
        assert_eq!(l.words[0].text, "M0");
        let mut l = row("A0 19,8O");
        vote(&mut l, &[row("AO 19,80"), row("A0 19,80")]);
        assert_eq!(l.text(), "A0 19,80");
        let mut l = row("A0 12,40");
        l.words[1].conf = 0.61;
        let mut p = PageText { lines: vec![l], ..Default::default() };
        let alt = PageText { lines: vec![row("AO 12,49")], ..Default::default() };
        assert_eq!(fuse(&mut p, &alt), 0);
        correct(&mut p, "A => XX\nA0 => A9\n12,4 => 10");
        assert_eq!(p.lines[0].text(), "A9 12,40");
    }

    #[test]
    fn filtered_variants_cannot_outvote_a_number() {
        let mut line = row("Menge 17,50");
        let filtered = vec![row("Menge 17,80"); 4];
        check_strokes(&mut line, &[row("Menge 17,50")], &filtered);
        assert_eq!(line.text(), "Menge 17,50");
        assert!(line.words[1].check_number);
        let mut weak = row("Betrag");
        weak.words[0].conf = 0.68;
        check_strokes(&mut weak, &[], &[row("Beitrag"), row("Beitrag")]);
        assert_eq!(weak.text(), "Betrag");
        check_strokes(&mut weak, &[row("Beitrag")], &[row("Beitrag"), row("Beitrag")]);
        assert_eq!(weak.text(), "Beitrag");
    }

    #[test]
    fn number_disputes_survive_high_mean_confidence() {
        let mut line = row("Menge 17,50");
        vote(&mut line, &[row("Menge 17,50"), row("Menge 17,80"), row("Menge 17,80")]);
        assert!(line.words[1].check_number);
        assert!(!line.words[0].check_number);
        let mut p = PageText { lines: vec![line], ..Default::default() };
        correct(&mut p, "17,50 => 17,80");
        assert!(!p.lines[0].words[1].check_number);
        let mut line = row("Menge 17,50");
        vote(&mut line, &[row("Menge 17,50"), row("Menge 17,50"), row("Menge 17,80")]);
        assert!(!line.words[1].check_number);
    }

    #[test]
    fn prose_columns_only() {
        let mut p = PageText { width: 250, lines: vec![row("links steht Text rechts auch Text"); 6], ..Default::default() };
        reading_order(&mut p);
        assert_eq!(p.lines.len(), 12);
        assert_eq!(p.lines[5].text(), "links steht Text");
        assert_eq!(p.lines[6].text(), "rechts auch Text");
        p.lines = vec![row("Ware 2 neu Anzahl 2 kg"); 6];
        reading_order(&mut p);
        assert_eq!(p.lines.len(), 6);
    }

    /// A shaded table cell stays grey even if the scanner made it grainy; a shadow goes.
    #[test]
    fn grainy_shaded_cells_stay_grey() {
        let grain = |x: u32, y: u32| ((x * 7919 + y * 104_729) % 25) as u8;
        let mut img = RgbImage::from_fn(1240, 1754, |x, y| {
            // The second one is a row of usual height.
            let cell = (600..1000).contains(&x) && ((800..950).contains(&y) || (1200..1236).contains(&y));
            // Fades out all around.
            let r = (x as f32 - 350.).hypot(y as f32 - 450.);
            Rgb([if cell { 195 + grain(x, y) } else { (205. + r / 4.).min(255.) as u8 }; 3])
        });
        level(&mut img, 150.);
        let mean = |x0: u32, y0: u32, x1: u32, y1: u32| {
            let n = (x1 - x0) * (y1 - y0);
            (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).map(|(x, y)| img.get_pixel(x, y)[0] as u32).sum::<u32>() / n
        };
        for (x, y) in [(610, 810), (800, 870), (960, 910), (700, 1203), (900, 1203)] {
            let m = mean(x, y, x + 30, y + 30);
            assert!(m < 220, "{x} {y}: {m}");
        }
        // Tiles along the shadow of a fold that is deeper here and there; a row of a table.
        let fields = |ends: f32| {
            let tone = |i: usize| match (i / 59, i % 59) {
                (40, 10..=31) => 222.,
                (40, _) => ends,
                _ => 253.,
            };
            let mut field = vec![false; 59 * 84];
            keep_grainy_fields(&(0..field.len()).map(tone).collect::<Vec<_>>(), &mut field, 59, 84);
            field.iter().filter(|f| **f).count()
        };
        assert_eq!((fields(210.), fields(253.)), (0, 22));
        // A small sheet of grey paper under a white lid is no field.
        let mut slip = RgbImage::from_fn(1240, 1754, |x, y| Rgb([if (100..900).contains(&x) && (100..1100).contains(&y) { 215 + grain(x, y) / 2 } else { 255 }; 3]));
        level(&mut slip, 150.);
        assert!(slip.get_pixel(500, 600)[0] > 245, "{}", slip.get_pixel(500, 600)[0]);
        assert!(mean(300, 400, 450, 500) > 245, "shadow: {}", mean(300, 400, 450, 500));
    }
}
