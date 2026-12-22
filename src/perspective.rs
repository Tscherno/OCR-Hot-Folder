//! Planar page rectification for a light sheet on a dark background.
//! Only accept four independent, straight paper edges. Curved pages and
//! partial views are left to the existing document model.
use image::{imageops, GrayImage, Rgb, RgbImage};

type Point = (f64, f64);

fn median(v: &mut [f64]) -> f64 {
    let n = v.len() / 2;
    *v.select_nth_unstable_by(n, f64::total_cmp).1
}

/// Sample each border along its middle 70% and estimate the line with the
/// Theil–Sen slope. Reject short edges, shadows and dark internal frames.
fn edge(g: &GrayImage, vertical: bool, reverse: bool) -> Option<Point> {
    let (n, len) = if vertical { g.dimensions() } else { (g.height(), g.width()) };
    let mut pts = vec![];
    let radius = (n / 400).clamp(2, 10);
    for j in 0..81 {
        let y = len * (1200 + 70 * j) / 8000;
        let get = |k: u32| {
            let x = if reverse { n - 1 - k } else { k };
            if vertical {
                g.get_pixel(x, y)[0]
            } else {
                g.get_pixel(y, x)[0]
            }
        };
        let outer = (0..radius).map(|k| get(k) as u32).sum::<u32>() / radius;
        if outer > 155 {
            continue;
        }
        let threshold = (outer + 55).max(170) as u8;
        let Some(k) = (radius..n / 3).find(|&k| {
            get(k) >= threshold
                && get(k + radius) >= threshold
                && get(k + 2 * radius) >= threshold
                && get(k - radius).saturating_add(32) < get(k + radius)
        }) else {
            continue;
        };
        let x = if reverse { n - 1 - k } else { k };
        pts.push((y as f64, x as f64));
    }
    if pts.len() < 52 {
        return None;
    }
    let mut slopes = Vec::new();
    for (i, &(s, v)) in pts.iter().enumerate() {
        for &(t, w) in &pts[i + 1..] {
            if t - s > len as f64 * 0.15 {
                slopes.push((w - v) / (t - s));
            }
        }
    }
    if slopes.is_empty() {
        return None;
    }
    let a = median(&mut slopes);
    if a.abs() > 0.38 {
        return None;
    }
    let mut offsets: Vec<_> = pts.iter().map(|(s, v)| v - a * s).collect();
    let b = median(&mut offsets);
    let tolerance = (n as f64 * 0.004).max(2.);
    if offsets.iter().filter(|o| (**o - b).abs() <= tolerance).count() < 50 {
        return None;
    }
    Some((a, b))
}

fn corners(g: &GrayImage) -> Option<[Point; 4]> {
    let (w, h) = g.dimensions();
    if w.min(h) < 160 {
        return None;
    }
    let left = edge(g, true, false)?;
    let right = edge(g, true, true)?;
    let top = edge(g, false, false)?;
    let bottom = edge(g, false, true)?;
    let intersect = |(a, b): Point, (c, d): Point| {
        let x = (a * d + b) / (1. - a * c);
        (x, c * x + d)
    };
    let p = [intersect(left, top), intersect(right, top), intersect(right, bottom), intersect(left, bottom)];
    if p.iter().any(|&(x, y)| x < 0. || x > w as f64 - 1. || y < 0. || y > h as f64 - 1.) {
        return None;
    }
    let dx = [p[1].0 - p[0].0, p[2].0 - p[3].0];
    let dy = [p[3].1 - p[0].1, p[2].1 - p[1].1];
    let plausible = |[a, b]: [f64; 2], n: u32| a.min(b) > n as f64 * 0.52 && a.max(b) < 1.5 * a.min(b);
    if !plausible(dx, w) || !plausible(dy, h) {
        return None;
    }
    Some(p)
}

// On a desk, luminance alone can be almost the same on wood and paper.
// Track the darkest colour channel and look for a sustained step into paper.
// Each ray has one vote so dense print cannot dominate the line fit.
fn photo_edge(g: &GrayImage, vertical: bool, reverse: bool, outer_bias: i32) -> Option<(Point, Vec<Point>)> {
    let (n, len) = if vertical { g.dimensions() } else { (g.height(), g.width()) };
    let r = (n / 100).clamp(2, 8);
    let mut pts = vec![];
    let mut sums = vec![0i32; n as usize + 1];
    for j in 1..100 {
        let y = len * j / 100;
        for i in 0..n / 2 + 3 * r {
            let x = if reverse { n - 1 - i } else { i };
            let v = if vertical { g.get_pixel(x, y) } else { g.get_pixel(y, x) };
            sums[i as usize + 1] = sums[i as usize] + v[0] as i32;
        }
        let avg = |i: u32, k: u32| (sums[(i + k) as usize] - sums[i as usize]) / k as i32;
        let outer = avg(0, r);
        let mut best = 22;
        let mut hit = None;
        let mut exterior = outer;
        for i in r..n / 2 {
            // Once a substantial patch of paper has been crossed, a
            // transition from ink back to white is not a page boundary.
            if i >= 4 * r {
                exterior = exterior.max(avg(i - 4 * r, 3 * r));
            }
            let inner = avg(i, r);
            let delta = inner - avg(i - r, r);
            if delta > best && inner >= 90 && inner > outer + 16 && inner > exterior + 10 && avg(i + r, 2 * r) > outer + 10 {
                best = delta + outer_bias;
                hit = Some(if reverse { n - i } else { i });
            }
        }
        if let Some(x) = hit {
            pts.push((y as f64, x as f64 - 0.5));
        }
    }
    if pts.len() < 24 {
        return None;
    }
    let tol = (n as f64 * 0.006).max(2.);
    let inlier = |(a, b): Point, (y, x): Point| (a * y + b - x).abs() <= tol;
    let mut line = (0., 0.);
    let mut best = 0;
    for (i, &(s, v)) in pts.iter().enumerate().step_by(2) {
        for &(t, w) in pts[i + 1..].iter().step_by(2) {
            if t - s < 0.16 * len as f64 {
                continue;
            }
            let a = (w - v) / (t - s);
            if a.abs() > 0.72 {
                continue;
            }
            let candidate = (a, v - a * s);
            let votes = pts.iter().filter(|&&p| inlier(candidate, p)).count();
            if votes > best {
                best = votes;
                line = candidate;
            }
        }
    }
    if best < 24 {
        return None;
    }
    for _ in 0..2 {
        let (mut sy, mut sx, mut syy, mut syx, mut count) = (0., 0., 0., 0., 0.);
        for &(y, x) in pts.iter().filter(|&&p| inlier(line, p)) {
            sy += y;
            sx += x;
            syy += y * y;
            syx += y * x;
            count += 1.;
        }
        if count < 24. {
            return None;
        }
        let a = (count * syx - sy * sx) / (count * syy - sy * sy);
        if a.abs() > 0.72 {
            return None;
        }
        line = (a, (sx - a * sy) / count);
    }
    pts.retain(|&p| inlier(line, p));
    Some((line, pts))
}

fn photo_corners(img: &RgbImage) -> Option<[Point; 4]> {
    let (width, height) = img.dimensions();
    let scale = (850. / width.max(height) as f64).min(1.);
    let (w, h) = ((width as f64 * scale).round() as u32, (height as f64 * scale).round() as u32);
    if w.min(h) < 160 {
        return None;
    }
    let small = imageops::thumbnail(img, w, h);
    let g = GrayImage::from_fn(w, h, |x, y| image::Luma([*small.get_pixel(x, y).0.iter().min().unwrap()]));
    // Prefer sharp steps. If internal text wins, repeat with a bias
    // towards the first clear transition from the outside.
    photo_quad(&g, 0).or_else(|| photo_quad(&g, 50)).map(|p| {
        p.map(|(x, y)| {
            (
                ((x + 0.5) * width as f64 / w as f64 - 0.5).clamp(0., width as f64 - 1.),
                ((y + 0.5) * height as f64 / h as f64 - 0.5).clamp(0., height as f64 - 1.),
            )
        })
    })
}

fn photo_quad(g: &GrayImage, bias: i32) -> Option<[Point; 4]> {
    let (w, h) = g.dimensions();
    let (left, l) = photo_edge(g, true, false, bias)?;
    let (right, r) = photo_edge(g, true, true, bias)?;
    let (top, t) = photo_edge(g, false, false, bias)?;
    let (bottom, b) = photo_edge(g, false, true, bias)?;
    let intersect = |(a, b): Point, (c, d): Point| {
        let x = (a * d + b) / (1. - a * c);
        (x, c * x + d)
    };
    let p = [intersect(left, top), intersect(right, top), intersect(right, bottom), intersect(left, bottom)];
    let (w, h) = (w as f64, h as f64);
    if p.iter().any(|&(x, y)| x < -1. || y < -1. || x > w || y > h) {
        return None;
    }
    let supported = |pts: Vec<Point>, lo: f64, hi: f64, len: f64| {
        let span = hi - lo;
        let hits = pts.iter().filter(|&&(u, _)| u >= lo && u <= hi).count() as f64;
        span >= 0.32 * len
            && hits >= 55. * span / len
            && pts.iter().any(|&(u, _)| u >= lo && u < lo + 0.25 * span)
            && pts.iter().any(|&(u, _)| u <= hi && u > hi - 0.25 * span)
    };
    let [a, c, d, e] = p;
    // Near full-frame scans have too little exterior to distinguish the
    // edge of a page from an internal border.
    if (d.0 - a.0) * (e.1 - c.1) - (d.1 - a.1) * (e.0 - c.0) > 1.80 * w * h {
        return None;
    }
    let similar = |x: f64, y: f64| x.max(y) < 1.65 * x.min(y);
    if !supported(l, a.1, e.1, h)
        || !supported(r, c.1, d.1, h)
        || !supported(t, a.0, c.0, w)
        || !supported(b, e.0, d.0, w)
        || !similar(c.0 - a.0, d.0 - e.0)
        || !similar(e.1 - a.1, d.1 - c.1)
    {
        return None;
    }
    Some(p)
}

// Cubic interpolation keeps small punctuation sharp across the projective
// transform. Bound the result by the local range to avoid ringing in paper.
fn cubic(img: &RgbImage, x: u32, y: u32, fx: f64, fy: f64) -> Rgb<u8> {
    let weights = |t: f64| {
        [-0.5 * t * (1. - t) * (1. - t), 1. + t * t * (1.5 * t - 2.5), t * (0.5 + t * (2. - 1.5 * t)), 0.5 * t * t * (t - 1.)]
    };
    let (a, b) = (weights(fx), weights(fy));
    let mut sum = [0.; 3];
    let mut lo = [255u8; 3];
    let mut hi = [0u8; 3];
    for (j, wy) in b.into_iter().enumerate() {
        for (i, wx) in a.into_iter().enumerate() {
            let px = img.get_pixel(x - 1 + i as u32, y - 1 + j as u32);
            for k in 0..3 {
                sum[k] += wx * wy * px[k] as f64;
                if (1..=2).contains(&i) && (1..=2).contains(&j) {
                    lo[k] = lo[k].min(px[k]);
                    hi[k] = hi[k].max(px[k]);
                }
            }
        }
    }
    Rgb(std::array::from_fn(|k| (sum[k].round() as u8).clamp(lo[k], hi[k])))
}

pub fn rectify(img: &RgbImage) -> Option<RgbImage> {
    let [a, b, c, d] = corners(&imageops::grayscale(img)).or_else(|| photo_corners(img))?;
    let dist = |a: Point, b: Point| (a.0 - b.0).hypot(a.1 - b.1);
    let width = dist(a, b).max(dist(c, d)).round() as u32 + 1;
    let height = dist(a, d).max(dist(b, c)).round() as u32 + 1;
    // Inverse mapping from the unit square into the measured quadrilateral.
    let (dx, dy) = (a.0 - b.0 + c.0 - d.0, a.1 - b.1 + c.1 - d.1);
    let (u, v) = (b.0 - c.0, b.1 - c.1);
    let (s, t) = (d.0 - c.0, d.1 - c.1);
    let det = u * t - s * v;
    if det.abs() < 1. {
        return None;
    }
    let g = (dx * t - s * dy) / det;
    let h = (u * dy - dx * v) / det;
    if 1. + g.min(0.) + h.min(0.) < 0.4 {
        return None;
    }
    let project =
        |x: f64, y: f64, z: f64, i: f64, j: f64| (x + ((1. + g) * y - x) * i + ((1. + h) * z - x) * j) / (1. + g * i + h * j);
    Some(RgbImage::from_fn(width, height, |x, y| {
        let (i, j) = (x as f64 / (width - 1) as f64, y as f64 / (height - 1) as f64);
        let x = project(a.0, b.0, d.0, i, j).clamp(0., img.width() as f64 - 1.);
        let y = project(a.1, b.1, d.1, i, j).clamp(0., img.height() as f64 - 1.);
        let (x0, y0) = (x as u32, y as u32);
        let (x1, y1) = ((x0 + 1).min(img.width() - 1), (y0 + 1).min(img.height() - 1));
        let (fx, fy) = (x.fract(), y.fract());
        if width.max(height) < 1200 && x0 > 0 && y0 > 0 && x0 + 2 < img.width() && y0 + 2 < img.height() {
            return cubic(img, x0, y0, fx, fy);
        }
        Rgb(std::array::from_fn(|ch| {
            let row = |k| img.get_pixel(x0, k)[ch] as f64 * (1. - fx) + img.get_pixel(x1, k)[ch] as f64 * fx;
            (row(y0) * (1. - fy) + row(y1) * fy).round() as u8
        }))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_receipt_on_light_wood() {
        let mut pic = RgbImage::from_pixel(620, 850, Rgb([220, 181, 125]));
        for y in 210..660 {
            for x in 133 + y / 20..420 + y / 17 {
                let ink = (275..585).contains(&y) && y % 29 < 4 && (210..390).contains(&x);
                pic.put_pixel(x, y, if ink { Rgb([32; 3]) } else { Rgb([208, 208, 204]) });
            }
        }
        let flat = rectify(&pic).unwrap();
        assert!((287..300).contains(&flat.width()) && (447..456).contains(&flat.height()), "{:?}", flat.dimensions());
        assert!(flat.pixels().filter(|p| p[0] < 90).count() > 6000);
        let clipped = imageops::crop_imm(&pic, 180, 0, 440, 850).to_image();
        assert!(rectify(&clipped).is_none());
    }

    #[test]
    fn corrects_trapezoid_without_losing_ink() {
        let pic = RgbImage::from_fn(650, 820, |x, y| {
            let top = 40 + x / 14;
            let left = 100 - y / 12;
            let right = 545 + y / 14;
            if y < top || y > 765 || x < left || x > right {
                Rgb([65; 3])
            } else if x >= left + 14 && x < left + 21 && (125..710).contains(&y) {
                Rgb([16, 31, 181])
            } else {
                Rgb([248; 3])
            }
        });
        let result = rectify(&pic).unwrap();
        assert!(result.width() > 540 && result.height() > 680);
        assert!(result.pixels().filter(|p| p[2] < 100).count() < 1500);
        for y in 120..610 {
            assert!((10..28).any(|x| result.get_pixel(x, y)[0] < 40));
        }
    }
    #[test]
    fn rejects_internal_frame_and_partial_page() {
        let mut pic = RgbImage::from_pixel(600, 800, Rgb([255; 3]));
        for y in 0..800 {
            for x in 0..600 {
                if x == 50 || x == 550 || y == 50 || y == 750 {
                    pic.put_pixel(x, y, Rgb([0; 3]));
                }
            }
        }
        assert!(rectify(&pic).is_none());
        for x in 0..600 {
            for y in 0..60 {
                pic.put_pixel(x, y, Rgb([22; 3]));
            }
        }
        assert!(rectify(&pic).is_none());
    }
}
