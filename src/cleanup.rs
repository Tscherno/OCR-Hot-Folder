//! Image enhancement against scan artefacts (own code):
//! - streaks from a dirty scanner glass (thin lines across the whole page),
//! - fold creases and their shadows,
//! - specks (dust).

use image::RgbImage;

fn luma(img: &RgbImage) -> Vec<u8> {
    img.pixels().map(|p| ((p.0[0] as u32 * 299 + p.0[1] as u32 * 587 + p.0[2] as u32 * 114) / 1000) as u8).collect()
}

struct Pass {
    /// true: lines run top to bottom (columns); false: left to right (rows).
    vertical: bool,
    /// Share of the page length a line must cover (0..1).
    coverage: f32,
    /// Widest line that is still treated as an artefact (px).
    max_width: usize,
    /// How much darker than its surroundings a line pixel must be.
    diff: i32,
    /// Only lines that are grey, not black (fold creases; keeps printed rules and text).
    gray_only: bool,
}

/// Where a printed rule runs, as in a table: unbroken, with both ends well inside the page.
/// Folds and streaks run to the edge or fade out. Before and behind it there may be text.
fn rule(dark: &[bool]) -> Option<std::ops::Range<usize>> {
    let (len, run) = (dark.len(), (dark.len() / 40).max(12));
    let solid = |s: &[bool]| s.iter().filter(|d| **d).count() * 10 >= s.len() * 8;
    let starts = |s: &[bool]| s[0] && solid(s);
    let Some(first) = dark.windows(run).position(starts) else { return None };
    let Some(last) = dark.windows(run).rposition(|s| s[run - 1] && solid(s)).map(|i| i + run) else { return None };
    let margin = len / 30;
    let clean = |s: &[bool]| s.iter().filter(|d| **d).count() * 100 <= s.len() * 35;
    let ends = first > margin && len - last > margin && last > first;
    (ends && solid(&dark[first..last]) && clean(&dark[..first]) && clean(&dark[last..])).then_some(first..last)
}

/// Find and paint over thin lines that run through most of the page. Returns how many.
fn streak_pass(img: &mut RgbImage, p: &Pass) -> usize {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let l = luma(img);
    let (n, len) = if p.vertical { (w, h) } else { (h, w) };
    let idx = |i: usize, j: usize| if p.vertical { j * w + i } else { i * w + j };
    let r = p.max_width / 2 + 3;
    if n < 2 * r + 2 || len < 50 {
        return 0;
    }
    let darker = |i: usize, j: usize| -> bool {
        let v = l[idx(i, j)] as i32;
        if p.gray_only && !(90..=235).contains(&v) {
            return false;
        }
        let a = l[idx(i - r, j)] as i32;
        let b = l[idx(i + r, j)] as i32;
        v + p.diff < a.min(b)
    };
    // Score every line position: share of its length that is darker than both sides.
    let mut marked = vec![false; n];
    for i in r..n - r {
        let hits = (0..len).step_by(2).filter(|&j| darker(i, j)).count();
        marked[i] = hits as f32 / (len / 2).max(1) as f32 >= p.coverage;
    }
    // Group neighbouring positions into lines and repair them.
    let mut count = 0;
    let mut i = r;
    while i < n - r {
        if !marked[i] {
            i += 1;
            continue;
        }
        let a = i;
        while i < n - r && marked[i] {
            i += 1;
        }
        let b = i - 1;
        if b - a + 1 > p.max_width {
            continue;
        }
        // Any tone, and a little slant.
        let dark = |j: usize| {
            (a.saturating_sub(2).max(r)..=(b + 2).min(n - r - 1)).any(|i| {
                let v = l[idx(i, j)] as i32;
                v + p.diff < (l[idx(i - r, j)] as i32).min(l[idx(i + r, j)] as i32)
            })
        };
        if let Some(run) = rule(&(0..len).map(dark).collect::<Vec<_>>()) {
            // The fold of a small sheet ends inside the picture too, but its tone varies.
            let run: Vec<usize> = run.collect();
            let tones: Vec<u8> = run
                .chunks_exact((len / 25).max(8).min(run.len()))
                .map(|part| {
                    let mut v: Vec<u8> = part.iter().map(|&j| (a.saturating_sub(2)..=(b + 2).min(n - 1)).map(|i| l[idx(i, j)]).min().unwrap()).collect();
                    let middle = v.len() / 2;
                    *v.select_nth_unstable(middle).1
                })
                .collect();
            let even = tones.iter().max().unwrap() - tones.iter().min().unwrap() <= 45;
            if !p.gray_only || even {
                continue;
            }
        }
        // A straight ruled box or a table has two endpoints inside the page.
        // Scanner glass streaks usually reach at least one paper edge. Be
        // especially conservative for solid rules even at high sensitivity.
        let mid = (a + b) / 2;
        let edge = (len / 24).max(2);
        let edge_hits = (0..edge).filter(|&j| darker(mid, j) || darker(mid, len - 1 - j)).count();
        let mut vals: Vec<u8> = (0..len).step_by(2).filter(|&j| darker(mid, j)).map(|j| l[idx(mid, j)]).collect();
        if vals.is_empty() {
            continue;
        }
        let pos = vals.len() / 2;
        let tone = *vals.select_nth_unstable(pos).1;
        let end = (len / 110).max(2);
        let reaches_edge = (0..end).any(|j| darker(mid, j) || darker(mid, len - 1 - j));
        if !p.gray_only && (!reaches_edge || edge_hits < edge / 4 + 1) {
            // Faint printed rules on noisy paper can vary by ~15 levels
            // along the page. Only protect uniform tones with two margins.
            let stable = vals.iter().filter(|v| v.abs_diff(tone) < 19).count();
            let near_end = (0..(len / 40).max(2)).any(|j| darker(mid, j) || darker(mid, len - 1 - j));
            if tone < 90 || (!near_end && stable * 5 >= vals.len() * 4) {
                continue;
            }
        }
        // A printed rule is evenly dark along its length; a fold crease is not.
        // Grey lines that are even are left alone (they are part of the document).
        if p.gray_only {
            let mid = (a + b) / 2;
            let vals: Vec<f32> = (0..len).step_by(2).map(|j| l[idx(mid, j)] as f32).filter(|v| *v < 235.0).collect();
            if vals.len() > 10 {
                let mean = vals.iter().sum::<f32>() / vals.len() as f32;
                let sd = (vals.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / vals.len() as f32).sqrt();
                if sd < 18.0 {
                    continue;
                }
            }
        }
        count += 1;
        let (left, right) = (a.saturating_sub(2), (b + 2).min(n - 1));
        for j in 0..len {
            let pl: [u8; 3] = img.as_raw()[idx(left, j) * 3..idx(left, j) * 3 + 3].try_into().unwrap();
            let pr: [u8; 3] = img.as_raw()[idx(right, j) * 3..idx(right, j) * 3 + 3].try_into().unwrap();
            let span = (right - left) as f32;
            let (ll, lr) = (l[idx(left, j)], l[idx(right, j)]);
            for k in a..=b {
                let t = (k - left) as f32 / span;
                let mut px = [0u8; 3];
                if ll.min(lr) < 128 {
                    // A text stroke touches the line here: continue it with the darker side.
                    let src = if ll < lr { &pl } else { &pr };
                    px.copy_from_slice(&src[..3]);
                } else {
                    for c in 0..3 {
                        px[c] = (pl[c] as f32 * (1.0 - t) + pr[c] as f32 * t).round() as u8;
                    }
                }
                let o = idx(k, j);
                let cur = l[o] as i32;
                let target = (px[0] as i32 * 299 + px[1] as i32 * 587 + px[2] as i32 * 114) / 1000;
                // On translucent streaks, dark pixels substantially below
                // the streak's own tone are printed ink. Restore attenuation
                // without whitening the crossing stroke.
                if !p.gray_only && tone >= 64 && cur + 24 < tone as i32 {
                    let old = &img.as_raw()[o * 3..o * 3 + 3];
                    for c in 0..3 {
                        px[c] = (old[c] as u32 * 255 / tone as u32).min(px[c] as u32) as u8;
                    }
                }
                // Only lighten: keeps text that crosses the line.
                if cur < target - p.diff / 2 {
                    let (x, y) = ((o % w) as u32, (o / w) as u32);
                    img.put_pixel(x, y, image::Rgb(px));
                }
            }
        }
    }
    count
}

/// Streaks from a dirty scanner glass. `direction`: vertical | horizontal | both.
/// `sensitivity` 0..100: higher also finds shorter or fainter lines.
pub fn remove_scan_lines(img: &mut RgbImage, direction: &str, sensitivity: u8) -> usize {
    let s = sensitivity.min(100) as f32 / 100.0;
    let coverage = 0.9 - 0.6 * s;
    let diff = (35.0 - 20.0 * s) as i32;
    let mut n = 0;
    if direction != "horizontal" {
        n += streak_pass(img, &Pass { vertical: true, coverage, max_width: 8, diff, gray_only: false });
    }
    if direction == "horizontal" || direction == "both" {
        n += streak_pass(img, &Pass { vertical: false, coverage, max_width: 6, diff, gray_only: false });
    }
    n
}

/// First follow narrow tracks with stable width and optical
/// density. This also covers a skew introduced by a previous scan. The older
/// pass remains useful for opaque or irregular streaks.
pub fn repair_scan_lines(img: &mut RgbImage, direction: &str, sensitivity: u8) -> usize {
    let mut count = 0;
    for vertical in [true, false] {
        if (vertical && direction == "horizontal") || (!vertical && direction != "horizontal" && direction != "both") {
            continue;
        }
        if vertical {
            count += crate::quality::repair_bands(img,sensitivity.min(100));
        }
        count += repair_tracks(img, vertical, sensitivity.min(100));
    }
    count + remove_scan_lines(img, direction, sensitivity)
}

#[derive(Clone, Copy)]
struct Sample {
    start: usize,
    row: usize,
    width: usize,
    transmission: [u8; 3],
}

/// A hit is a dark run bounded by paper of similar colour. Match the first
/// and last bands before fitting the entire track, to exclude printed rules.
fn repair_tracks(img: &mut RgbImage, vertical: bool, sensitivity: u8) -> usize {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let (n, len) = if vertical { (w, h) } else { (h, w) };
    if len < 200 || n < 55 {
        return 0;
    }
    let at = |x: usize, y: usize| if vertical { y * w + x } else { x * w + y };
    let lum = luma(img);
    let diff = 24 - sensitivity as i32 * 16 / 100;
    let mut by_row: Vec<Vec<Sample>> = vec![Vec::new(); len];
    let mut top = vec![0usize; n];
    let mut bottom = vec![0usize; n];
    let band = (len / 12).max(16);
    let data = img.as_raw();
    for y in 0..len {
        let l = |x: usize| lum[at(x, y)] as i32;
        let mut x = 3;
        while x < n - 9 {
            let left = l(x - 1);
            if left < 164 || left - l(x) < diff || (left - l(x - 2)).abs() > 14 {
                x += 1;
                continue;
            }
            let mut end = x + 1;
            while end < x + 8 && left - l(end) >= diff - 3 {
                end += 1;
            }
            let right = l(end);
            if (left - right).abs() > 12 || (l(end + 1) - right).abs() > 14 || right - l(end - 1) < diff - 3 {
                x += 1;
                continue;
            }
            let mut transmission = [0u8; 3];
            for c in 0..3 {
                let base = data[at(x - 1, y) * 3 + c] as usize + data[at(end, y) * 3 + c] as usize;
                let ink = (x..end).map(|p| data[at(p, y) * 3 + c] as usize).sum::<usize>();
                let denom = (base * (end - x)).max(1);
                transmission[c] = ((510 * ink + denom / 2) / denom).min(255) as u8;
            }
            if transmission.iter().copied().min().unwrap() > 30 {
                if by_row[y].len() >= 256 {
                    return 0;
                }
                if y < band {
                    top[x] += 1;
                }
                if y >= len - band {
                    bottom[x] += 1;
                }
                by_row[y].push(Sample { start: x, row: y, width: end - x, transmission });
            }
            x = end + 1;
        }
    }
    let median = |v: &mut [usize]| {
        let middle = v.len() / 2;
        *v.select_nth_unstable(middle).1
    };
    let minimum = (band / 10).max(4);
    // Dense repeated bars or textured artwork are not scanner tracks.
    if top.iter().filter(|v| **v >= minimum).count() > 64 || bottom.iter().filter(|v| **v >= minimum).count() > 64 {
        return 0;
    }
    let drift = (len / 48).clamp(5, 44);
    let support = (len * (46 - sensitivity as usize * 30 / 100) / 100).max(45);
    let mut used = vec![false; n];
    let mut count = 0;
    for a in 2..n - 3 {
        if used[a] || top[a] < minimum {
            continue;
        }
        for b in a.saturating_sub(drift)..=(a + drift).min(n - 1) {
            if bottom[b] < minimum {
                continue;
            }
            let mut slope = (b as f64 - a as f64) / (len - band) as f64;
            let mut offset = a as f64 - slope * band as f64 * 0.5;
            let mut hits = Vec::new();
            for radius in [1.65, 0.82] {
                hits.clear();
                for (y, row) in by_row.iter().enumerate() {
                    let center = offset + slope * y as f64;
                    let i = row.partition_point(|p| (p.start as f64) < center - radius);
                    if let Some(hit) = row.get(i).filter(|p| (p.start as f64 - center).abs() <= radius) {
                        hits.push(*hit);
                    }
                }
                if hits.len() < support {
                    break;
                }
                let (sx, sy, syy, sxy) = hits.iter().fold((0., 0., 0., 0.), |(sx, sy, syy, sxy), p| {
                    let (x, y) = (p.start as f64, p.row as f64);
                    (sx + x, sy + y, syy + y * y, sxy + x * y)
                });
                let m = hits.len() as f64;
                slope = (m * sxy - sx * sy) / (m * syy - sy * sy).max(1.);
                offset = (sx - slope * sy) / m;
            }
            if hits.len() < support {
                continue;
            }
            let width = median(&mut hits.iter().map(|p| p.width).collect::<Vec<_>>());
            let trans: [usize; 3] =
                std::array::from_fn(|c| median(&mut hits.iter().map(|p| p.transmission[c] as usize).collect::<Vec<_>>()));
            hits.retain(|p| p.width == width && (0..3).all(|c| trans[c].abs_diff(p.transmission[c] as usize) < 17));
            if hits.len() < support || hits[0].row.min(len - 1 - hits.last().unwrap().row) > len / 55 {
                continue;
            }
            // Restrict correction to observed stretches. Bridge small holes in
            // the evidence (ink crossings), never the larger gaps of a broken line.
            let continuous = hits.len() * 100 >= len * 65;
            let mut trace = vec![None; len];
            for hit in &hits {
                trace[hit.row] = Some(hit.start);
            }
            for pair in hits.windows(2) {
                let (p, q) = (pair[0], pair[1]);
                if q.row - p.row > if continuous { (len / 9).clamp(12, 150) } else { (len / 55).clamp(6, 23) } {
                    continue;
                }
                for y in p.row + 1..q.row {
                    let predicted = (offset + slope * y as f64).round() as usize;
                    trace[y] = Some(predicted.clamp(p.start.min(q.start), p.start.max(q.start)));
                }
            }
            for (y, start) in trace.into_iter().enumerate() {
                let Some(x) = start else { continue };
                // If this row is a gap and not a crossing, leave it untouched.
                let side = (lum[at(x - 1, y)] as usize + lum[at(x + width, y)] as usize) / 2;
                if side > 180 && (x..x + width).all(|k| lum[at(k, y)] as usize + 5 > side) {
                    continue;
                }
                for k in x..x + width {
                    let (px, py) = if vertical { (k, y) } else { (y, k) };
                    let pixel = img.get_pixel_mut(px as u32, py as u32);
                    for (ch, t) in pixel.0.iter_mut().zip(trans) {
                        *ch = ((*ch as usize * 255 + t / 2) / t).min(255) as u8;
                    }
                }
            }
            let lo = hits.iter().map(|p| p.start).min().unwrap();
            let hi = hits.iter().map(|p| p.start).max().unwrap() + width;
            used[lo..hi].fill(true);
            count += 1;
            break;
        }
    }
    count
}

/// Fold creases and shadows: flatten the paper brightness, then remove grey crease lines.
pub fn remove_fold_marks(img: &mut RgbImage) -> usize {
    // Straight folds first (exact per row/column), then what remains of gradients.
    flatten_lines(img, false);
    flatten_lines(img, true);
    flatten_background(img);
    let mut n = 0;
    for vertical in [true, false] {
        n += streak_pass(img, &Pass { vertical, coverage: 0.45, max_width: 12, diff: 12, gray_only: true });
    }
    n
}

/// Even out the paper brightness (shadows of folds, uneven lighting).
pub fn flatten_background(img: &mut RgbImage) {
    let (w, h) = img.dimensions();
    // Blocks of about 1/24 of the page: shading boxes (table heads, stamps) are smaller
    // and keep their grey; fold shadows and uneven lighting are larger.
    let block = (w.min(h) / 24).max(24);
    let (bw, bh) = (w.div_ceil(block) as usize, h.div_ceil(block) as usize);
    let l = luma(img);
    // 90th percentile of every block is the paper brightness there.
    let mut bg = vec![255f32; bw * bh];
    for by in 0..bh {
        for bx in 0..bw {
            let mut hist = [0u32; 256];
            let mut cnt = 0;
            for y in (by as u32 * block)..((by as u32 + 1) * block).min(h) {
                for x in (bx as u32 * block)..((bx as u32 + 1) * block).min(w) {
                    hist[l[(y * w + x) as usize] as usize] += 1;
                    cnt += 1;
                }
            }
            let mut acc = 0;
            for (v, c) in hist.iter().enumerate() {
                acc += c;
                if acc as f32 >= cnt as f32 * 0.9 {
                    bg[by * bw + bx] = v as f32;
                    break;
                }
            }
        }
    }
    keep_sharp_grey_regions(&mut bg, bw, bh);
    // Blocks covered by pictures or dense print: take the brightest neighbour instead.
    let src = bg.clone();
    for by in 0..bh {
        for bx in 0..bw {
            if src[by * bw + bx] >= 110.0 {
                continue;
            }
            let mut best = src[by * bw + bx];
            for dy in -2i32..=2 {
                for dx in -2i32..=2 {
                    let (x, y) = (bx as i32 + dx, by as i32 + dy);
                    if x >= 0 && y >= 0 && (x as usize) < bw && (y as usize) < bh {
                        best = best.max(src[y as usize * bw + x as usize]);
                    }
                }
            }
            bg[by * bw + bx] = best;
        }
    }
    let at = |fx: f32, fy: f32| -> f32 {
        let fx = fx.clamp(0.0, (bw - 1) as f32);
        let fy = fy.clamp(0.0, (bh - 1) as f32);
        let (x0, y0) = (fx as usize, fy as usize);
        let (x1, y1) = ((x0 + 1).min(bw - 1), (y0 + 1).min(bh - 1));
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let top = bg[y0 * bw + x0] * (1.0 - tx) + bg[y0 * bw + x1] * tx;
        let bot = bg[y1 * bw + x0] * (1.0 - tx) + bg[y1 * bw + x1] * tx;
        top * (1.0 - ty) + bot * ty
    };
    for (x, y, p) in img.enumerate_pixels_mut() {
        let b = at(x as f32 / block as f32 - 0.5, y as f32 / block as f32 - 0.5).max(40.0);
        let f = (250.0 / b).clamp(1.0, 3.0);
        if f > 1.01 {
            for c in 0..3 {
                p.0[c] = (p.0[c] as f32 * f).min(255.0) as u8;
            }
        }
    }
}

/// Grey areas with sharp borders (a grey card, a coloured form, a shaded box) are part of the
/// document, not shadows: shadows and uneven light change gradually from block to block.
/// Such regions get the paper level, so they are left as they are.
fn keep_sharp_grey_regions(bg: &mut [f32], bw: usize, bh: usize) {
    let mut s: Vec<f32> = bg.iter().cloned().filter(|v| *v >= 110.0).collect();
    if s.is_empty() {
        return;
    }
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let paper = s[s.len() * 3 / 4];
    let dark = |v: f32| v < paper - 6.0 && v >= 110.0;
    let mut comp = vec![usize::MAX; bw * bh];
    let mut stack = Vec::new();
    for start in 0..bw * bh {
        if comp[start] != usize::MAX || !dark(bg[start]) {
            continue;
        }
        comp[start] = start;
        stack.push(start);
        let mut members = Vec::new();
        while let Some(i) = stack.pop() {
            members.push(i);
            let (x, y) = (i % bw, i / bw);
            let mut nb = Vec::with_capacity(4);
            if x > 0 { nb.push(i - 1); }
            if x + 1 < bw { nb.push(i + 1); }
            if y > 0 { nb.push(i - bw); }
            if y + 1 < bh { nb.push(i + bw); }
            for j in nb {
                if comp[j] == usize::MAX && dark(bg[j]) {
                    comp[j] = start;
                    stack.push(j);
                }
            }
        }
        let mean = members.iter().map(|&i| bg[i]).sum::<f32>() / members.len() as f32;
        let depth = paper - mean;
        let (mut border, mut sharp) = (0, 0);
        for &i in &members {
            let (x, y) = (i % bw, i / bw);
            let mut nb = Vec::with_capacity(4);
            if x > 0 { nb.push(i - 1); }
            if x + 1 < bw { nb.push(i + 1); }
            if y > 0 { nb.push(i - bw); }
            if y + 1 < bh { nb.push(i + bw); }
            for j in nb {
                if comp[j] == start {
                    continue;
                }
                border += 1;
                if bg[j] - bg[i] > (depth * 0.6).max(12.0) {
                    sharp += 1;
                }
            }
        }
        if border > 0 && sharp * 10 >= border * 6 {
            for &i in &members {
                bg[i] = 250.0;
            }
        }
    }
}

/// Straight folds run across the whole page: bring every row (or column) to the paper level
/// of the page, measured as the 90th percentile of its brightness.
pub fn flatten_lines(img: &mut RgbImage, columns: bool) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let l = luma(img);
    let (n, len) = if columns { (w, h) } else { (h, w) };
    let idx = |i: usize, j: usize| if columns { j * w + i } else { i * w + j };
    let p90 = |i: usize| -> f32 {
        let mut hist = [0u32; 256];
        let mut cnt = 0;
        for j in (0..len).step_by(2) {
            hist[l[idx(i, j)] as usize] += 1;
            cnt += 1;
        }
        let mut acc = 0;
        for (v, c) in hist.iter().enumerate() {
            acc += c;
            if acc as f32 >= cnt as f32 * 0.9 {
                return v as f32;
            }
        }
        255.0
    };
    let levels: Vec<f32> = (0..n).map(p90).collect();
    let mut sorted = levels.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let paper = sorted[sorted.len() / 2];
    if paper < 120.0 {
        return;
    }
    // Runs of darker rows. A fold shadow fades in and out softly; a printed grey band or
    // rule starts and ends with a sharp step. Sharp runs are part of the document.
    let darker = |i: usize| levels[i] < paper - 4.0 && levels[i] >= paper * 0.6;
    let mut keep = vec![false; n];
    let mut i = 0;
    while i < n {
        if !darker(i) {
            i += 1;
            continue;
        }
        let a = i;
        // A crease often breaks into pieces a few rows apart: join them (gaps up to 3 rows).
        let mut b = i;
        while i < n {
            if darker(i) {
                b = i;
                i += 1;
            } else if i + 1 < n && (i + 1..(i + 4).min(n)).any(&darker) {
                i += 1;
            } else {
                break;
            }
        }
        i = b + 1;
        let depth = paper - levels[a..=b].iter().cloned().fold(f32::MAX, f32::min);
        // Sharp = half the depth is reached within a few rows from each end (a slightly
        // skewed edge of a card or band spreads over several rows; a shadow over dozens).
        // An end at the page border counts as sharp.
        let t = (n / 200).max(6);
        let half = paper - depth * 0.5;
        let sharp_in = a == 0 || (a..=b.min(a + t)).any(|k| levels[k] <= half);
        let sharp_out = b + 1 >= n || (b.saturating_sub(t).max(a)..=b).any(|k| levels[k] <= half);
        // A printed band or a card is flat inside (most rows near the deepest level); a fold
        // crease is V-shaped. Thin runs (rules) are judged by the step to the next row.
        let plateau = levels[a..=b].iter().filter(|v| **v <= paper - depth * 0.7).count() * 10 >= (b - a + 1) * 6;
        let step_in = if a > 0 { (levels[a - 1] - levels[a]).max(0.0) } else { depth };
        let step_out = if b + 1 < n { (levels[b + 1] - levels[b]).max(0.0) } else { depth };
        let crisp = step_in > depth * 0.5 && step_out > depth * 0.5;
        let sharp = depth > 0.0 && !(a == 0 && b + 1 >= n) && (crisp || (sharp_in && sharp_out && plateau && b - a + 1 > 2 * t));
        if sharp {
            for k in keep.iter_mut().take(b + 1).skip(a) {
                *k = true;
            }
        }
    }
    for i in 0..n {
        // Only rows that are clearly darker than the paper, and not by too much (pictures).
        let lv = levels[i].max(1.0);
        if keep[i] || lv >= paper - 4.0 || lv < paper * 0.6 {
            continue;
        }
        let f = paper / lv;
        for j in 0..len {
            let o = idx(i, j);
            let (x, y) = ((o % w) as u32, (o / w) as u32);
            let px = img.get_pixel_mut(x, y);
            for c in 0..3 {
                px.0[c] = (px.0[c] as f32 * f).min(255.0) as u8;
            }
        }
    }
}

/// Remove dark specks no larger than `size`×`size` pixels. A black dot in a line of print
/// stays: "Berlin · Bonn", dots leading to a page number. Returns how many.
pub fn remove_specks(img: &mut RgbImage, size: u32, dpi: f32) -> usize {
    const SPECK: u8 = 1;
    const PRINT: u8 = 2;
    let (w, h) = (img.width() as usize, img.height() as usize);
    let l = luma(img);
    let g = image::GrayImage::from_raw(w as u32, h as u32, l.clone()).unwrap();
    let thr = crate::ocr::otsu(&g).saturating_add(1);
    let size = size.clamp(1, 20);
    let max_area = (size * size) as usize;
    let mut kind = vec![0u8; w * h];
    // Isolated specks: their pixels and left, right, middle row.
    let mut specks: Vec<(Vec<usize>, i64, i64, i64)> = vec![];
    let mut stack = Vec::new();
    let mut comp = Vec::new();
    for start in 0..w * h {
        if kind[start] != 0 || l[start] >= thr {
            continue;
        }
        kind[start] = SPECK;
        stack.push(start);
        comp.clear();
        while let Some(i) = stack.pop() {
            if comp.len() <= max_area {
                comp.push(i);
            } else {
                kind[i] = PRINT;
            }
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                        let j = ny as usize * w + nx as usize;
                        if kind[j] == 0 && l[j] < thr {
                            kind[j] = SPECK;
                            stack.push(j);
                        }
                    }
                }
            }
        }
        if comp.len() > max_area {
            comp.iter().for_each(|i| kind[*i] = PRINT);
            continue;
        }
        // Only isolated specks: nothing dark close by (keeps i-dots, periods, accents).
        let r = (size * 3) as i64;
        let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, 0i64, 0i64);
        for &i in &comp {
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        let alone = ((y0 - r).max(0)..=(y1 + r).min(h as i64 - 1))
            .all(|y| ((x0 - r).max(0)..=(x1 + r).min(w as i64 - 1)).all(|x| l[y as usize * w + x as usize] >= thr || comp.contains(&(y as usize * w + x as usize))));
        if alone {
            specks.push((comp.clone(), x0, x1, (y0 + y1) / 2));
        }
    }
    let (row, reach) = ((0.3 * dpi / 25.4) as i64, (4. * dpi / 25.4) as i64);
    let same = (dpi / 300.).round().max(1.) as i64;
    // What comes next to the side at this height: print (true) or another dot, and how far.
    let next = |from: i64, step: i64, cy: i64| {
        (1..=reach).map(|d| (d, from + d * step)).take_while(|(_, x)| (0..w as i64).contains(x)).find_map(|(d, x)| {
            let at = |y: i64| if (0..h as i64).contains(&y) { kind[y as usize * w + x as usize] } else { 0 };
            if (cy - row..=cy + row).any(|y| at(y) == PRINT) {
                Some((true, d))
            } else {
                (cy - same..=cy + same).any(|y| at(y) == SPECK).then_some((false, d))
            }
        })
    };
    let in_line = |(comp, x0, x1, cy): &(Vec<usize>, i64, i64, i64)| {
        comp.iter().any(|i| l[*i] < 110)
            && match (next(*x0, -1, *cy), next(*x1, 1, *cy)) {
                (Some((true, _)), Some(_)) | (Some(_), Some((true, _))) => true,
                (Some((_, a)), Some((_, b))) => (a - b).abs() <= 2 * same,
                _ => false,
            }
    };
    let dust: Vec<_> = specks.iter().filter(|s| !in_line(s)).collect();
    for i in dust.iter().flat_map(|s| &s.0) {
        img.put_pixel((i % w) as u32, (i / w) as u32, image::Rgb([255, 255, 255]));
    }
    dust.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn page() -> RgbImage {
        let mut img = RgbImage::from_pixel(400, 500, Rgb([250, 250, 250]));
        // "Text": short dark blocks.
        for row in 0..20 {
            for k in 0..12 {
                for y in 0..8 {
                    for x in 0..14 {
                        img.put_pixel(20 + k * 30 + x, 20 + row * 24 + y, Rgb([20, 20, 20]));
                    }
                }
            }
        }
        img
    }

    #[test]
    fn removes_vertical_streak() {
        let mut img = page();
        for y in 0..500 {
            for x in 201..203 {
                img.put_pixel(x, y, Rgb([60, 60, 60]));
            }
        }
        let n = remove_scan_lines(&mut img, "vertical", 50);
        assert_eq!(n, 1);
        // A gap between the text blocks is paper again.
        assert!(img.get_pixel(202, 18).0[0] > 200);
        // Text crossing the streak survives.
        assert!(img.get_pixel(202, 24).0[0] < 100);
    }

    #[test]
    fn preserves_long_form_rules_when_cleaning_streaks() {
        let mut img = RgbImage::from_pixel(500, 640, Rgb([255; 3]));
        for y in 18..622 {
            img.put_pixel(70, y, Rgb([0; 3]));
        }
        for x in 24..474 {
            img.put_pixel(x, 400, Rgb([35; 3]));
        }
        for x in 0..500 {
            img.put_pixel(x, 190, Rgb([136; 3]));
        }
        assert_eq!(remove_scan_lines(&mut img, "both", 50), 1);
        assert_eq!(img.get_pixel(70, 155)[0], 0);
        assert_eq!(img.get_pixel(255, 400)[0], 35);
        assert_eq!(img.get_pixel(255, 190)[0], 255);
        let mut faded = RgbImage::from_pixel(600, 440, Rgb([238; 3]));
        for x in 36..550 {
            let tone = 100 + (x % 28) as u8;
            faded.put_pixel(x, 230, Rgb([tone; 3]));
        }
        let source = faded.clone();
        assert_eq!(remove_scan_lines(&mut faded, "both", 50), 0);
        assert_eq!(faded, source);
    }

    #[test]
    fn flattens_fold_shadow() {
        // A real fold shadow fades in and out (here over 30 rows, darkest 170).
        let mut img = page();
        for y in 220..280u32 {
            let d = 1.0 - ((y as f32 - 250.0).abs() / 30.0).min(1.0);
            let v = (250.0 - 80.0 * d) as u8;
            for x in 0..400 {
                if img.get_pixel(x, y).0[0] > 200 {
                    img.put_pixel(x, y, Rgb([v, v, v]));
                }
            }
        }
        remove_fold_marks(&mut img);
        assert!(img.get_pixel(5, 250).0[0] > 215, "shadow left: {}", img.get_pixel(5, 250).0[0]);
    }

    #[test]
    fn keeps_printed_grey_band_and_rule() {
        // A printed grey band (sharp edges) and a thin grey rule across the page stay.
        let mut img = page();
        for y in 300..320 {
            for x in 10..390 {
                if img.get_pixel(x, y).0[0] > 200 {
                    img.put_pixel(x, y, Rgb([215, 215, 215]));
                }
            }
        }
        for x in 0..400 {
            img.put_pixel(x, 150, Rgb([150, 150, 150]));
            img.put_pixel(x, 151, Rgb([150, 150, 150]));
        }
        remove_fold_marks(&mut img);
        assert!(img.get_pixel(200, 310).0[0] < 228, "band faded: {}", img.get_pixel(200, 310).0[0]);
        assert!(img.get_pixel(200, 150).0[0] < 180, "rule faded: {}", img.get_pixel(200, 150).0[0]);
    }

    #[test]
    fn dots_in_a_line_of_print_are_no_dust() {
        let mut img = RgbImage::from_pixel(700, 200, Rgb([250; 3]));
        let mut block = |x0: u32, y0: u32, w: u32, h: u32, c: u8| (y0..y0 + h).for_each(|y| (x0..x0 + w).for_each(|x| img.put_pixel(x, y, Rgb([c; 3]))));
        block(50, 50, 150, 30, 20);
        block(218, 64, 3, 3, 20); // a middle dot between two words
        block(240, 50, 150, 30, 20);
        (0..8).for_each(|i| block(410 + 25 * i, 77, 3, 3, 20)); // dots leading to a number
        block(615, 50, 40, 30, 20);
        block(300, 120, 3, 3, 20); // dust below the line,
        block(20, 65, 3, 3, 20); // in the margin,
        block(224, 100, 3, 3, 20); // and between two lines
        block(50, 140, 300, 30, 20);
        assert_eq!(remove_specks(&mut img, 3, 300.), 3);
        assert_eq!([(219, 65), (411, 78), (586, 78), (301, 121), (21, 66), (225, 101)].map(|(x, y)| img.get_pixel(x, y)[0] < 100), [true, true, true, false, false, false]);
    }

    #[test]
    fn dust_does_not_protect_dust() {
        let mut img = RgbImage::from_pixel(1180, 1180, Rgb([255; 3]));
        let mut n = 7u32;
        let mut dice = |to: u32| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (n >> 8) % to
        };
        for _ in 0..1500 {
            let (x, y) = (dice(1177), dice(1177));
            (0..4).for_each(|i| img.put_pixel(x + i % 2, y + i / 2, Rgb([15; 3])));
        }
        // Without any print around only few of about a thousand separate specks may stay.
        let all = remove_specks(&mut img.clone(), 3, 1.);
        let gone = remove_specks(&mut img, 3, 300.);
        assert!(all > 700 && gone * 100 >= all * 97, "{gone} of {all}");
    }

    #[test]
    fn removes_specks_keeps_text() {
        let mut img = page();
        img.put_pixel(390, 495, Rgb([0, 0, 0]));
        let n = remove_specks(&mut img, 3, 300.);
        assert!(n >= 1);
        assert!(img.get_pixel(390, 495).0[0] > 200);
        assert!(img.get_pixel(25, 25).0[0] < 100);
    }
}


// ------------------------------------------------------------------ fold residue rounds
// After the general fold removal, remains of a crease often survive in short pieces. These
// rounds find where the folds of the page run (in the untouched scan, where they are clearest),
// look at exactly those places in the cleaned page, clean what is left there, and look again.

/// One fold line: for every segment along the page, where it runs across and how wide it is.
#[derive(Clone, Debug)]
pub struct FoldTrace {
    pub vertical: bool,
    /// (segment index along the line, position across, half width), sorted by segment.
    pub points: Vec<(usize, f32, f32)>,
}

impl FoldTrace {
    /// Position and half width at a segment, interpolated between found points.
    fn at(&self, k: usize) -> Option<(f32, f32)> {
        let p = &self.points;
        if p.is_empty() || k < p[0].0 || k > p[p.len() - 1].0 {
            return None;
        }
        let j = p.iter().position(|q| q.0 >= k)?;
        if p[j].0 == k || j == 0 {
            return Some((p[j].1, p[j].2));
        }
        let (a, b) = (p[j - 1], p[j]);
        let t = (k - a.0) as f32 / (b.0 - a.0) as f32;
        Some((a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t))
    }
    fn mean_pos(&self) -> f32 {
        self.points.iter().map(|p| p.1).sum::<f32>() / self.points.len().max(1) as f32
    }
}

/// Segment length along a line for a resolution.
fn fold_segment(dpi: f32) -> usize {
    ((64.0 * dpi / 300.0) as usize).max(32)
}

/// Find fold lines running across (vertical = false: horizontal folds) the page.
/// Per segment of ~64 px along the page, the brightness profile across (median of the segment)
/// shows a fold as a soft dip a few pixels wide in plain paper; printed rules are thin and dark,
/// text has ink nearby. Dips that line up over a fifth of the page or more form a fold.
pub fn find_fold_traces(img: &RgbImage, dpi: f32, vertical: bool) -> Vec<FoldTrace> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let l = luma(img);
    let (len, across) = if vertical { (h, w) } else { (w, h) };
    let at = |along: usize, acr: usize| -> u8 { if vertical { l[along * w + acr] } else { l[acr * w + along] } };
    let seg = fold_segment(dpi);
    let n_seg = len / seg;
    if n_seg < 5 || across < 64 {
        return vec![];
    }
    let min_fw = (dpi / 150.0).max(2.0);
    let max_fw = dpi / 10.0;
    // (segment, position, half width, depth)
    let mut found: Vec<(usize, f32, f32, f32)> = Vec::new();
    let mut rules: Vec<(usize, usize)> = Vec::new();
    let mut vals = Vec::with_capacity(seg);
    for k in 0..n_seg {
        let mut prof = vec![0f32; across];
        let mut ink = vec![false; across];
        let mut dark = vec![0f32; across];
        // Share of pixels far below the row's median: strokes of (light) writing, not a fold.
        let mut spiky = vec![0f32; across];
        for a in 0..across {
            vals.clear();
            let mut nd = 0;
            for t in (k * seg..(k + 1) * seg).step_by(2) {
                let v = at(t, a);
                vals.push(v);
                if v < 170 {
                    nd += 1;
                }
            }
            ink[a] = vals.iter().any(|v| *v < 120);
            dark[a] = nd as f32 / vals.len() as f32;
            vals.sort_unstable();
            prof[a] = vals[vals.len() / 2] as f32;
            let lim = prof[a] - 30.0;
            spiky[a] = vals.iter().filter(|v| (**v as f32) < lim).count() as f32 / vals.len() as f32;
        }
        // Thin printed lines in this segment (kept apart from folds).
        for a in 6..across - 6 {
            if dark[a] >= 0.3 && dark[a - 6] < 0.05 && dark[a + 6] < 0.05 {
                rules.push((k, a));
            }
        }
        let r = 14;
        for a in r..across - r {
            let v = prof[a];
            if (a - 4..=a + 4).any(|b| prof[b] < v) || (a - 4..=a + 4).all(|b| prof[b] == v) {
                continue;
            }
            if (a - r..=a + r).any(|b| ink[b]) {
                continue;
            }
            let left = prof[a - r..=a - 8].iter().sum::<f32>() / 7.0;
            let right = prof[a + 8..=a + r].iter().sum::<f32>() / 7.0;
            let base = left.min(right);
            let depth = base - v;
            if base < 150.0 || depth < 2.5 || (left - right).abs() >= depth {
                continue;
            }
            let half = base - depth / 2.0;
            let mut lo = a;
            while lo > a - r && prof[lo - 1] < half {
                lo -= 1;
            }
            let mut hi = a;
            while hi < a + r && prof[hi + 1] < half {
                hi += 1;
            }
            let fw = (hi - lo + 1) as f32;
            if fw < min_fw || fw > max_fw {
                continue;
            }
            // A fold shades the paper evenly along the line; writing has single dark strokes.
            if (lo.saturating_sub(3)..=(hi + 3).min(across - 1)).any(|b| spiky[b] > 0.06) {
                continue;
            }
            found.push((k, (lo + hi) as f32 / 2.0, fw / 2.0, depth));
        }
    }
    // Link the dips into lines: next segment within a few steps, position drifting little.
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap()));
    let mut chains: Vec<Vec<(usize, f32, f32, f32)>> = Vec::new();
    for d in found {
        let mut best: Option<(usize, f32)> = None;
        for (ci, c) in chains.iter().enumerate() {
            let last = c[c.len() - 1];
            if last.0 >= d.0 || d.0 - last.0 > 12 {
                continue;
            }
            let dist = (d.1 - last.1).abs();
            if dist <= 3.0 + 0.5 * (d.0 - last.0) as f32 && best.map(|b| dist < b.1).unwrap_or(true) {
                best = Some((ci, dist));
            }
        }
        match best {
            Some((ci, _)) => chains[ci].push(d),
            None => chains.push(vec![d]),
        }
    }
    let min_span = (n_seg / 5).max(4);
    chains
        .into_iter()
        .filter(|c| c.len() >= 4 && c[c.len() - 1].0 - c[0].0 + 1 >= min_span)
        .map(|c| FoldTrace { vertical, points: c.iter().map(|d| (d.0, d.1, d.2)).collect() })
        // A line that continues a printed rule is that rule (faint parts of it), not a fold.
        .filter(|t| {
            rules.iter().filter(|(k, a)| t.at(*k).map(|(p, _)| (p - *a as f32).abs() <= 3.0).unwrap_or(false)).count() < 2
        })
        .collect()
}

/// Clean what is left along fold traces: in the band of each fold, light grey pixels without
/// ink close by take the paper colour measured just outside the band. Returns changed pixels.
pub fn clean_fold_traces(img: &mut RgbImage, traces: &[FoldTrace], dpi: f32, widen: usize) -> usize {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let l = luma(img);
    let seg = fold_segment(dpi);
    let mut changed = 0;
    for tr in traces {
        let vertical = tr.vertical;
        let (len, across) = if vertical { (h, w) } else { (w, h) };
        let idx = |along: usize, acr: usize| -> usize { if vertical { along * w + acr } else { acr * w + along } };
        let n_seg = len / seg;
        let (k0, k1) = (tr.points[0].0, tr.points[tr.points.len() - 1].0);
        for k in k0.saturating_sub(1)..=(k1 + 1).min(n_seg.saturating_sub(1)) {
            let Some((pos, hw)) = tr.at(k.clamp(k0, k1)) else { continue };
            let hw = (hw * 1.5).ceil() as usize + 1 + widen;
            let c = pos.round() as usize;
            if c < hw + 9 || c + hw + 9 >= across {
                continue;
            }
            let (b0, b1) = (c - hw, c + hw);
            let along_end = if k + 1 == n_seg { len } else { (k + 1) * seg };
            // Paper colour just outside the band.
            let mut ref_px: [Vec<u8>; 3] = [vec![], vec![], vec![]];
            for t in (k * seg..along_end).step_by(2) {
                for a in (b0 - 8..b0 - 2).chain(b1 + 3..b1 + 9) {
                    let i = idx(t, a);
                    if l[i] >= 150 {
                        let p = img.as_raw();
                        for ch in 0..3 {
                            ref_px[ch].push(p[i * 3 + ch]);
                        }
                    }
                }
            }
            if ref_px[0].len() < 20 {
                continue;
            }
            let mut rc = [0u8; 3];
            for ch in 0..3 {
                ref_px[ch].sort_unstable();
                rc[ch] = ref_px[ch][ref_px[ch].len() / 2];
            }
            let rl = ((rc[0] as u32 * 299 + rc[1] as u32 * 587 + rc[2] as u32 * 114) / 1000) as f32;
            // Typical brightness inside the band: only even shading near it is fold; anything
            // much darker is a mark or writing and stays.
            let mut band: Vec<u8> = (k * seg..along_end).step_by(2).flat_map(|t| (b0..=b1).map(move |a| (t, a))).map(|(t, a)| l[idx(t, a)]).collect();
            band.sort_unstable();
            let bm = band[band.len() / 2] as f32;
            for t in k * seg..along_end {
                for a in b0..=b1 {
                    let i = idx(t, a);
                    let v = l[i] as f32;
                    if v < 150.0 || v >= rl - 2.0 || v < bm - 30.0 {
                        continue;
                    }
                    // Ink close by (text crossing the fold): leave it.
                    let near_ink = (t.saturating_sub(2)..=(t + 2).min(len - 1))
                        .any(|tt| (a.saturating_sub(2)..=(a + 2).min(across - 1)).any(|aa| l[idx(tt, aa)] < 150));
                    if near_ink {
                        continue;
                    }
                    let (x, y) = ((i % w) as u32, (i / w) as u32);
                    let p = img.get_pixel_mut(x, y);
                    let [r, g, b] = p.0;
                    if r.max(g).max(b) - r.min(g).min(b) >= 30 {
                        continue;
                    }
                    p.0 = rc;
                    changed += 1;
                }
            }
        }
    }
    changed
}

/// Fold residue rounds: fold positions from the untouched scan, then up to `rounds` rounds of
/// cleaning; from the second round on, the cleaned page is searched again and only lines that
/// match a fold of the scan (same direction, within 6 px) are cleaned, a little wider each time.
/// Stops early when a round changes nothing. Returns (fold lines, pixels changed per round).
pub fn fold_residue_rounds(orig: &RgbImage, img: &mut RgbImage, dpi: f32, rounds: u32) -> (usize, Vec<usize>) {
    if rounds == 0 || orig.dimensions() != img.dimensions() {
        return (0, vec![]);
    }
    let mut folds = find_fold_traces(orig, dpi, false);
    folds.extend(find_fold_traces(orig, dpi, true));
    let mut per_round = Vec::new();
    if folds.is_empty() {
        return (0, per_round);
    }
    let mut todo = folds.clone();
    for r in 0..rounds as usize {
        let n = clean_fold_traces(img, &todo, dpi, r);
        per_round.push(n);
        if n == 0 && r > 0 {
            break;
        }
        // Look again: what still forms a fold line in the cleaned page, at a known fold?
        let mut again = find_fold_traces(img, dpi, false);
        again.extend(find_fold_traces(img, dpi, true));
        let matched: Vec<FoldTrace> = again
            .into_iter()
            .filter(|t| folds.iter().any(|f| f.vertical == t.vertical && (f.mean_pos() - t.mean_pos()).abs() <= 6.0))
            .collect();
        // Known folds stay in the list (their remains may be too faint to trace by now).
        todo = folds.iter().cloned().chain(matched).collect();
    }
    (folds.len(), per_round)
}

// ------------------------------------------------------------------ output page cleaning
// For the pictures in the PDF: paper grain, colour fringes, ragged edges of black print.

/// Paper texture and scanner grain in light areas become plain paper colour.
/// Only pixels close to the paper brightness and nearly colourless are touched.
pub fn filter_background_texture(img: &mut RgbImage) {
    let l = luma(img);
    let mut hist = [0u32; 256];
    for v in &l {
        hist[*v as usize] += 1;
    }
    let total: u32 = hist.iter().sum();
    let (mut acc, mut paper) = (0u32, 255u8);
    for (v, c) in hist.iter().enumerate() {
        acc += c;
        if acc as f32 >= total as f32 * 0.9 {
            paper = v as u8;
            break;
        }
    }
    if paper < 150 {
        return; // dark page or a photo: leave it
    }
    // Mean colour of the paper.
    let (mut sum, mut n) = ([0u64; 3], 0u64);
    for (p, v) in img.pixels().zip(&l) {
        if *v >= paper.saturating_sub(8) {
            for c in 0..3 {
                sum[c] += p.0[c] as u64;
            }
            n += 1;
        }
    }
    if n == 0 {
        return;
    }
    let pc = [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8];
    let lim = paper.saturating_sub(28);
    let (w, h) = (img.width() as usize, img.height() as usize);
    // Light grey left over (grain, remains of fold creases, faint specks): pixels between
    // the paper limit and ink that have no ink close by and are not part of a grey area
    // (shading boxes, table heads keep their grey).
    let mut light = vec![0u32; w * h];
    let mut ink = vec![0u32; w * h];
    for (i, (p, v)) in img.pixels().zip(&l).enumerate() {
        let [r, g, b] = p.0;
        let chroma = r.max(g).max(b) - r.min(g).min(b);
        if *v < 150 || chroma >= 30 {
            ink[i] = 1;
        } else if *v < lim {
            light[i] = 1;
        }
    }
    let il = integral(&light, w, h);
    let ii = integral(&ink, w, h);
    let area = |t: &[u32], x: usize, y: usize, rx: usize, ry: usize| -> u32 {
        let (x0, y0, x1, y1) = (x.saturating_sub(rx), y.saturating_sub(ry), (x + rx + 1).min(w), (y + ry + 1).min(h));
        let s = w + 1;
        t[y1 * s + x1] + t[y0 * s + x0] - t[y0 * s + x1] - t[y1 * s + x0]
    };
    let rect = |t: &[u32], x: usize, y: usize, r: usize| area(t, x, y, r, r);
    // A printed rule is thin and nearly continuous along its length; a crease remnant is a
    // broken-up, thicker streak. Masks: anything not paper, and the same widened by one
    // pixel across (so a slightly wavy rule still counts as continuous).
    let line_len = 30usize;
    let np: Vec<u32> = (0..w * h).map(|i| (light[i] | ink[i]) as u32).collect();
    let mut or_v = vec![0u32; w * h]; // any of rows y-1..=y+1
    let mut or_h = vec![0u32; w * h]; // any of columns x-1..=x+1
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            or_v[i] = (np[i] == 1 || (y > 0 && np[i - w] == 1) || (y + 1 < h && np[i + w] == 1)) as u32;
            or_h[i] = (np[i] == 1 || (x > 0 && np[i - 1] == 1) || (x + 1 < w && np[i + 1] == 1)) as u32;
        }
    }
    let inp = integral(&np, w, h);
    let iov = integral(&or_v, w, h);
    let ioh = integral(&or_h, w, h);
    let span = 2 * line_len as u32 + 1;
    let row_at = |t: &[u32], x: usize, y: isize| -> u32 {
        if y < 0 || y as usize >= h { 0 } else { area(t, x, y as usize, line_len, 0) }
    };
    let col_at = |t: &[u32], x: isize, y: usize| -> u32 {
        if x < 0 || x as usize >= w { 0 } else { area(t, x as usize, y, 0, line_len) }
    };
    let on_rule = |x: usize, y: usize| -> bool {
        let (xi, yi) = (x as isize, y as isize);
        let horiz = area(&iov, x, y, line_len, 0) >= span * 85 / 100
            && row_at(&inp, x, yi - 5) <= span / 4
            && row_at(&inp, x, yi + 5) <= span / 4;
        let vert = area(&ioh, x, y, 0, line_len) >= span * 85 / 100
            && col_at(&inp, xi - 5, y) <= span / 4
            && col_at(&inp, xi + 5, y) <= span / 4;
        horiz || vert
    };
    // In a grey area (about a third of the neighbourhood clearly grey) nothing is whitened,
    // so shaded boxes and grey cards keep an even tone instead of turning blotchy.
    let grey_area = 16u32;
    let mut lone = vec![false; w * h];
    let mut keep = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let dens = rect(&il, x, y, 3);
            if dens >= grey_area {
                keep[i] = true;
            } else if light[i] == 1 && rect(&ii, x, y, 2) == 0 {
                if !on_rule(x, y) {
                    lone[i] = true;
                }
            }
        }
    }
    // Decide by the area, not the single pixel: the mean brightness of the paper around it
    // (31×31, writing left out). Areas just at the limit would otherwise turn ragged.
    // Which areas are plain paper is decided per block of 24 px and by area, not by pixel:
    // a block is a tint (kept) when it is clearly darker than the page's paper — how much is
    // "clearly" depends on how even that paper is — and even inside (printed tints are flat,
    // paper grain is not). Tints spread to similar neighbours so a surface stays whole, and
    // tiny tint patches count as paper. Median of each block: a block half on a band takes the
    // side that covers most of it.
    let bs = 24usize;
    let (bw, bh) = (w.div_ceil(bs), h.div_ceil(bs));
    let mut bm = vec![f32::NAN; bw * bh];
    let mut biqr = vec![f32::NAN; bw * bh];
    for by in 0..bh {
        for bx in 0..bw {
            let mut hist = [0u32; 256];
            let mut n = 0u32;
            for y in by * bs..((by + 1) * bs).min(h) {
                for x in bx * bs..((bx + 1) * bs).min(w) {
                    let v = l[y * w + x];
                    if v >= 150 {
                        hist[v as usize] += 1;
                        n += 1;
                    }
                }
            }
            if n >= 16 {
                let q = |f: u32| -> f32 {
                    let mut acc = 0;
                    for (v, c) in hist.iter().enumerate() {
                        acc += c;
                        if acc * 4 >= n * f {
                            return v as f32;
                        }
                    }
                    255.0
                };
                bm[by * bw + bx] = q(2);
                biqr[by * bw + bx] = q(3) - q(1);
            }
        }
    }
    let limf = lim as f32;
    // The page's paper: most common block brightness, and how far paper blocks spread below it.
    let mut mh = [0u32; 256];
    for m in bm.iter().filter(|m| !m.is_nan()) {
        mh[*m as usize] += 1;
    }
    let mode = (150..256).max_by_key(|v| mh[*v]).unwrap_or(255) as f32;
    let mut near: Vec<f32> = bm.iter().cloned().filter(|m| !m.is_nan() && (m - mode).abs() <= 12.0).collect();
    near.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let spread = if near.is_empty() { 0.0 } else { mode - near[near.len() / 20] };
    let tint_thr = mode - (3.0 * spread).max(8.0);
    let mut grey = vec![false; bw * bh];
    for b in 0..bw * bh {
        let m = bm[b];
        if !m.is_nan() && (m < limf - 2.0 || (m < tint_thr && biqr[b] <= 4.0)) {
            grey[b] = true;
        }
    }
    // Spread into similar neighbours (a surface stays whole).
    let mut queue: std::collections::VecDeque<usize> = (0..bw * bh).filter(|b| grey[*b]).collect();
    let nbs = |b: usize| -> Vec<usize> {
        let (bx, by) = (b % bw, b / bw);
        let mut v = Vec::with_capacity(4);
        if bx > 0 { v.push(b - 1); }
        if bx + 1 < bw { v.push(b + 1); }
        if by > 0 { v.push(b - bw); }
        if by + 1 < bh { v.push(b + bw); }
        v
    };
    while let Some(b) = queue.pop_front() {
        for c in nbs(b) {
            if !grey[c] && !bm[c].is_nan() && bm[c] < (mode - 3.0).min(tint_thr + 4.0) && (bm[c] - bm[b]).abs() <= 3.0 {
                grey[c] = true;
                queue.push_back(c);
            }
        }
    }
    // Small tint patches (fewer than 8 blocks, none clearly grey) are paper.
    let mut seen = vec![false; bw * bh];
    for s0 in 0..bw * bh {
        if !grey[s0] || seen[s0] {
            continue;
        }
        let mut comp = vec![s0];
        seen[s0] = true;
        let mut k = 0;
        while k < comp.len() {
            for c in nbs(comp[k]) {
                if grey[c] && !seen[c] {
                    seen[c] = true;
                    comp.push(c);
                }
            }
            k += 1;
        }
        if comp.len() < 8 && comp.iter().all(|b| bm[*b] >= limf - 2.0) {
            for b in comp {
                grey[b] = false;
            }
        }
    }
    // Blocks that are nearly all writing follow their neighbours.
    for b in 0..bw * bh {
        if bm[b].is_nan() {
            let n = nbs(b);
            let g = n.iter().filter(|c| grey[**c]).count();
            grey[b] = g * 2 > n.len();
        }
    }
    let paper_block: Vec<bool> = grey.iter().map(|g| !g).collect();
    for (i, (p, v)) in img.pixels_mut().zip(&l).enumerate() {
        let [r, g, b] = p.0;
        let chroma = r.max(g).max(b) - r.min(g).min(b);
        let on_paper = paper_block[(i / w / bs) * bw + (i % w) / bs];
        if (*v >= lim && chroma < 30 && !keep[i] && on_paper) || (lone[i] && on_paper) {
            p.0 = pc;
        }
    }
}


/// Summed-area table with one extra row and column of zeros.
fn integral(m: &[u32], w: usize, h: usize) -> Vec<u32> {
    let s = w + 1;
    let mut t = vec![0u32; s * (h + 1)];
    for y in 0..h {
        let mut row = 0u32;
        for x in 0..w {
            row += m[y * w + x];
            t[(y + 1) * s + x + 1] = t[y * s + x + 1] + row;
        }
    }
    t
}

/// Colour scanners often record red, green and blue a pixel or two apart, giving coloured
/// fringes on black text. Shift red and blue onto green (±3 px) by best edge agreement.
pub fn align_color_components(img: &mut RgbImage) -> (i32, i32, i32, i32) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w < 50 || h < 50 {
        return (0, 0, 0, 0);
    }
    let ch = |c: usize| -> Vec<i32> { img.pixels().map(|p| p.0[c] as i32).collect() };
    let (r, g, b) = (ch(0), ch(1), ch(2));
    let step = ((w * h) / 300_000).max(1) as usize;
    let score = |a: &[i32], dx: i32, dy: i32| -> i64 {
        let mut s = 0i64;
        let mut i = 0usize;
        while i < (w * h) as usize {
            let (x, y) = (i as i32 % w, i as i32 / w);
            let (xs, ys) = (x + dx, y + dy);
            if xs >= 0 && ys >= 0 && xs < w && ys < h {
                s += (a[(ys * w + xs) as usize] - g[i]).abs() as i64;
            }
            i += step;
        }
        s
    };
    let best = |a: &[i32]| -> (i32, i32) {
        let mut bst = ((0, 0), score(a, 0, 0));
        for dy in -3..=3 {
            for dx in -3..=3 {
                let s = score(a, dx, dy);
                if s < bst.1 {
                    bst = ((dx, dy), s);
                }
            }
        }
        bst.0
    };
    let (rs, bs) = (best(&r), best(&b));
    if rs == (0, 0) && bs == (0, 0) {
        return (0, 0, 0, 0);
    }
    let src = img.clone();
    for y in 0..h {
        for x in 0..w {
            let p = img.get_pixel_mut(x as u32, y as u32);
            let rx = (x + rs.0).clamp(0, w - 1);
            let ry = (y + rs.1).clamp(0, h - 1);
            let bx = (x + bs.0).clamp(0, w - 1);
            let by = (y + bs.1).clamp(0, h - 1);
            p.0[0] = src.get_pixel(rx as u32, ry as u32).0[0];
            p.0[2] = src.get_pixel(bx as u32, by as u32).0[2];
        }
    }
    (rs.0, rs.1, bs.0, bs.1)
}

/// Black-and-white clean-up: isolated pixels go, one-pixel bumps on strokes ("pimples")
/// are shaved and pinholes in strokes filled (3×3 majority, strokes keep their shape).
/// `ink[i]` is true for black.
pub fn filter_pimples(ink: &mut [bool], w: usize, h: usize) {
    let src = ink.to_vec();
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let mut n = 0;
            // Which sides the dark neighbours lie on: left, right, top, bottom.
            let (mut all_l, mut all_r, mut all_t, mut all_b) = (true, true, true, true);
            for dy in 0..3usize {
                for dx in 0..3usize {
                    if (dy, dx) != (1, 1) && src[(y + dy - 1) * w + x + dx - 1] {
                        n += 1;
                        all_l &= dx == 0;
                        all_r &= dx == 2;
                        all_t &= dy == 0;
                        all_b &= dy == 2;
                    }
                }
            }
            let i = y * w + x;
            let one_sided = n > 0 && (all_l || all_r || all_t || all_b);
            if src[i] && (n == 0 || (n <= 3 && one_sided)) {
                ink[i] = false; // isolated pixel, or a bump sticking out of one side of a stroke
            } else if !src[i] && n >= 7 {
                ink[i] = true; // pinhole
            }
        }
    }
}

#[cfg(test)]
mod output_clean_tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn pimples_and_isolated_pixels() {
        let (w, h) = (20usize, 20usize);
        let mut ink = vec![false; w * h];
        for y in 5..15 {
            for x in 5..10 {
                ink[y * w + x] = true; // a stroke
            }
        }
        ink[2 * w + 2] = true; // isolated
        ink[10 * w + 10] = true; // bump on the stroke edge
        ink[8 * w + 7] = false; // pinhole
        filter_pimples(&mut ink, w, h);
        assert!(!ink[2 * w + 2]);
        assert!(!ink[10 * w + 10]);
        assert!(ink[8 * w + 7]);
        assert!(ink[10 * w + 6]);
    }

    #[test]
    fn texture_becomes_paper() {
        let mut img = RgbImage::from_pixel(60, 60, Rgb([240, 238, 235]));
        for i in 0..60 {
            img.put_pixel(i, i, Rgb([222, 220, 218])); // faint texture
            img.put_pixel(i, 30, Rgb([20, 20, 20])); // text stays
        }
        filter_background_texture(&mut img);
        assert_eq!(img.get_pixel(10, 10), img.get_pixel(40, 5));
        assert!(img.get_pixel(5, 30).0[0] < 50);
    }

    #[test]
    fn fold_rounds_clean_crease_remains_keep_text() {
        // Paper with a soft horizontal crease (dip 12, about 8 px wide) and some text above.
        let mut orig = RgbImage::from_pixel(1200, 600, Rgb([245, 245, 245]));
        for y in 280..300u32 {
            let d = 1.0 - ((y as f32 - 290.0).abs() / 5.0).min(1.0);
            let v = (245.0 - 14.0 * d) as u8;
            for x in 0..1200 {
                orig.put_pixel(x, y, Rgb([v, v, v]));
            }
        }
        for k in 0..20u32 {
            for y in 100..112 {
                for x in 0..10 {
                    orig.put_pixel(100 + k * 40 + x, y, Rgb([20, 20, 20]));
                }
            }
        }
        // The "cleaned" page still has broken pieces of the crease left.
        let mut img = RgbImage::from_pixel(1200, 600, Rgb([245, 245, 245]));
        for y in 100..112 {
            for k in 0..20u32 {
                for x in 0..10 {
                    img.put_pixel(100 + k * 40 + x, y, Rgb([20, 20, 20]));
                }
            }
        }
        for x in (0..1200u32).filter(|x| (x / 30) % 3 == 0) {
            for y in 288..292 {
                img.put_pixel(x, y, Rgb([228, 228, 228]));
            }
        }
        let (lines, rounds) = fold_residue_rounds(&orig, &mut img, 300.0, 3);
        assert!(lines >= 1, "no fold found");
        assert!(rounds[0] > 0);
        assert!(img.get_pixel(15, 290).0[0] > 240, "remains left: {}", img.get_pixel(15, 290).0[0]);
        assert!(img.get_pixel(105, 105).0[0] < 50, "text touched");
    }

    #[test]
    fn lone_grey_goes_rules_and_boxes_stay() {
        let mut img = RgbImage::from_pixel(200, 200, Rgb([245, 245, 245]));
        // Scattered grey crumbs (a broken crease remnant).
        for x in (10..190).step_by(9) {
            img.put_pixel(x, 40, Rgb([190, 190, 190]));
        }
        // A continuous thin grey rule and a grey shading box.
        for x in 10..190 {
            img.put_pixel(x, 100, Rgb([190, 190, 190]));
        }
        for y in 140..170 {
            for x in 40..160 {
                img.put_pixel(x, y, Rgb([200, 200, 200]));
            }
        }
        filter_background_texture(&mut img);
        assert!(img.get_pixel(19, 40).0[0] > 240, "crumb left");
        assert!(img.get_pixel(100, 100).0[0] < 200, "rule removed");
        assert!(img.get_pixel(100, 155).0[0] < 210, "box removed");
        assert!(img.get_pixel(41, 141).0[0] < 210, "box corner removed");
    }

    #[test]
    fn aligns_shifted_red() {
        // Green and blue show a dark bar at x 30..34, red shows it 2 px further right.
        let mut img = RgbImage::from_pixel(80, 80, Rgb([255, 255, 255]));
        for y in 20..60 {
            for x in 30..34 {
                img.get_pixel_mut(x, y).0[1] = 0;
                img.get_pixel_mut(x, y).0[2] = 0;
            }
            for x in 32..36 {
                img.get_pixel_mut(x, y).0[0] = 0;
            }
        }
        let (rx, ry, bx, by) = align_color_components(&mut img);
        assert_eq!((rx, ry, bx, by), (2, 0, 0, 0));
        assert_eq!(img.get_pixel(31, 40).0, [0, 0, 0]);
    }

    /// The rule of a table ends inside the page, a fold runs across all of it.
    #[test]
    fn table_rules_stay_and_folds_go() {
        let grain = |x: u32, y: u32| ((x * 7919 + y * 104_729) % 61) as u8;
        let mut img = RgbImage::from_pixel(1000, 1400, Rgb([255; 3]));
        for x in 100..900u32 {
            // A thin one that is a trifle crooked.
            let y = 300 + (x - 100) * 3 / 800;
            (y..y + 2).for_each(|y| img.put_pixel(x, y, Rgb([110; 3])));
        }
        for (y, from, to) in [(500, 90, 830), (900, 0, 1000)] {
            for x in from..to {
                (y..y + 3).for_each(|y| img.put_pixel(x, y, Rgb([100 + grain(x, y); 3])));
            }
        }
        // The fold of a smaller sheet, light and dark by turns.
        for x in 150..850u32 {
            (1100..1103).for_each(|y| img.put_pixel(x, y, Rgb([if x / 60 % 2 == 0 { 100 } else { 195 }; 3])));
        }
        remove_fold_marks(&mut img);
        repair_scan_lines(&mut img, "both", 70);
        let left = |y: u32, from: u32, to: u32| (from..to).filter(|x| img.get_pixel(*x, y + 1)[0] < 200).count();
        let thin = (100..900).filter(|x| (299..306).any(|y| img.get_pixel(*x, y)[0] < 200)).count();
        assert!(thin > 780, "thin rule: {thin}");
        assert!(left(500, 90, 830) > 700, "rule: {}", left(500, 90, 830));
        assert!(left(1100, 150, 850) < 100, "small sheet: {}", left(1100, 150, 850));
        assert!(left(900, 0, 1000) < 100, "fold: {}", left(900, 0, 1000));
    }
}
