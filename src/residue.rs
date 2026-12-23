//! What a scan leaves behind on otherwise clean paper: broken remains of fold lines, shadows of
//! punch holes, printed fold/punch marks in the left margin, the edge of the sheet and dust.
//! Works on the finished page (white paper) and looks at connected pieces, not at pixels, so
//! writing, rules, dashed cut lines, coloured print and grey table headers can be told apart.
use crate::tr;
use image::{Rgb, RgbImage};

#[derive(Clone, Copy, Default)]
pub struct Options {
    pub folds: bool,
    pub holes: bool,
    pub edges: bool,
    pub specks: bool,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Report {
    pub folds: usize,
    pub holes: usize,
    pub marks: usize,
    pub edges: usize,
    pub specks: usize,
}

impl Report {
    pub fn text(&self) -> Option<String> {
        let parts: Vec<String> = [
            (self.folds, tr!("fold lines", "Falzlinien")),
            (self.holes, tr!("punch holes", "Lochschatten")),
            (self.marks, tr!("fold and punch marks", "Falz- und Lochmarken")),
            (self.edges, tr!("sheet edges", "Papierkanten")),
            (self.specks, tr!("specks", "Staubpunkte")),
        ]
        .into_iter()
        .filter(|p| p.0 > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        let list = parts.join(", ");
        (!parts.is_empty()).then(|| tr!("traces of scanning removed ({list})", "Scanreste entfernt ({list})"))
    }
}

/// One connected piece darker than the paper; x1/y1 are exclusive.
struct Piece {
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    area: u32,
    min: u8,
    med: u8,
    /// Touches printed shading or is coloured: never a remnant.
    kept: bool,
    gone: bool,
}

impl Piece {
    fn w(&self) -> f32 {
        (self.x1 - self.x0) as f32
    }
    fn h(&self) -> f32 {
        (self.y1 - self.y0) as f32
    }
    fn cx(&self) -> f32 {
        (self.x0 + self.x1) as f32 / 2.0
    }
    fn cy(&self) -> f32 {
        (self.y0 + self.y1) as f32 / 2.0
    }
    fn free(&self) -> bool {
        !self.gone && !self.kept
    }
}

/// Paper is lifted to 255; darker than this belongs to a piece.
const PIECE: u8 = 236;
const INK: u8 = 165;
const COLOUR: u8 = 22;
/// Largest dot taken for dust, in mm. A full stop of 12 point print has 0.5.
const DUST: f32 = 0.8;
/// More dots than this are the grain of the paper. It is ignored once fewer than STRAY are left.
const TEXTURE: usize = 30_000;
const STRAY: usize = 1_500;

struct Sheet {
    w: usize,
    h: usize,
    l: Vec<u8>,
    chroma: Vec<u8>,
    shade: Vec<bool>,
    label: Vec<u32>,
    pieces: Vec<Piece>,
    grid: Vec<Vec<u32>>,
    cell: i32,
    cols: i32,
    mm: f32,
    /// Darker than this belongs to a piece: PIECE, less on grainy paper.
    cut: u8,
}

/// Visit 8-connected groups of `m`; `f(group pixels, [x0, y0, x1, y1])`.
fn groups(m: &[bool], w: usize, h: usize, mut f: impl FnMut(&[usize], [usize; 4])) {
    let mut seen = vec![false; m.len()];
    let mut list = Vec::new();
    for s in 0..m.len() {
        if !m[s] || seen[s] {
            continue;
        }
        list.clear();
        list.push(s);
        seen[s] = true;
        let mut b = [w, h, 0, 0];
        let mut k = 0;
        while k < list.len() {
            let i = list[k];
            k += 1;
            let (x, y) = (i % w, i / w);
            b = [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)];
            for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for xx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let j = yy * w + xx;
                    if m[j] && !seen[j] {
                        seen[j] = true;
                        list.push(j);
                    }
                }
            }
        }
        f(&list, b);
    }
}

/// Whether more than the share `need` of the (2r+1)² window around each pixel is set (0 = any).
fn window(m: &[bool], w: usize, h: usize, r: usize, need: f32) -> Vec<bool> {
    let mut sum = vec![0u32; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0;
        for x in 0..w {
            row += m[y * w + x] as u32;
            sum[(y + 1) * (w + 1) + x + 1] = sum[y * (w + 1) + x + 1] + row;
        }
    }
    let mut out = vec![false; w * h];
    for y in 0..h {
        let (a, b) = (y.saturating_sub(r), (y + r + 1).min(h));
        for x in 0..w {
            let (c, d) = (x.saturating_sub(r), (x + r + 1).min(w));
            let n = sum[b * (w + 1) + d] + sum[a * (w + 1) + c] - sum[a * (w + 1) + d] - sum[b * (w + 1) + c];
            out[y * w + x] = n > 0 && n as f32 > need * ((b - a) * (d - c)) as f32;
        }
    }
    out
}

impl Sheet {
    fn new(img: &RgbImage, lift: u8, mm: f32) -> Sheet {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let mut l = Vec::with_capacity(w * h);
        let mut chroma = Vec::with_capacity(w * h);
        for p in img.pixels() {
            let [r, g, b] = p.0;
            l.push((((r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000) as u8).saturating_add(lift));
            chroma.push(r.max(g).max(b) - r.min(g).min(b));
        }
        // Printed shading (table headers, boxes): large even light grey areas.
        let r = ((0.6 * mm) as usize).max(1);
        let shade = {
            let grey: Vec<bool> = l.iter().map(|v| *v < 250).collect();
            let dense = window(&grey, w, h, r, 0.85);
            let mut area = vec![false; w * h];
            groups(&dense, w, h, |g, b| {
                if (b[2] - b[0]) as f32 >= 15.0 * mm && (b[3] - b[1]) as f32 >= 1.5 * mm {
                    g.iter().for_each(|i| area[*i] = true);
                }
            });
            window(&area, w, h, 2 * r + 1, 0.0)
        };
        // The grain of recycled paper would stick to everything that lies on it.
        // Dots of a printed picture are coloured or dark.
        let darker = |cut: u8| l.iter().map(|v| *v < cut).collect::<Vec<bool>>();
        let dots = |m: &[bool], faintest: u8| {
            let mut n = 0;
            groups(m, w, h, |g, b| {
                let small = (b[2] - b[0]).max(b[3] - b[1]) as f32 <= DUST * mm;
                n += (small && g.iter().all(|i| l[*i] >= faintest && chroma[*i] <= 2 * COLOUR && !shade[*i])) as usize;
            });
            n
        };
        let mut m = darker(PIECE);
        let mut cut = PIECE;
        if dots(&m, INK) > TEXTURE {
            for c in [216, 196, 176, 156] {
                let fewer = darker(c);
                if dots(&fewer, 0) <= STRAY {
                    (m, cut) = (fewer, c);
                    break;
                }
            }
        }
        let mut label = vec![0u32; w * h];
        let mut pieces: Vec<Piece> = Vec::new();
        let mut vals = Vec::new();
        groups(&m, w, h, |g, b| {
            vals.clear();
            let (mut col, mut on_shade) = (0u64, false);
            for &i in g {
                label[i] = pieces.len() as u32 + 1;
                vals.push(l[i]);
                col += chroma[i] as u64;
                on_shade |= shade[i];
            }
            let mid = vals.len() / 2;
            let med = *vals.select_nth_unstable(mid).1;
            let coloured = col > COLOUR as u64 * g.len() as u64;
            pieces.push(Piece {
                x0: b[0] as i32,
                y0: b[1] as i32,
                x1: b[2] as i32,
                y1: b[3] as i32,
                area: g.len() as u32,
                min: *vals.iter().min().unwrap(),
                med,
                kept: coloured || on_shade,
                gone: false,
            });
        });
        let cell = (3.0 * mm).max(8.0) as i32;
        let cols = w as i32 / cell + 1;
        let mut grid = vec![Vec::new(); (cols * (h as i32 / cell + 1)) as usize];
        for (k, p) in pieces.iter().enumerate() {
            for gy in p.y0 / cell..=(p.y1 - 1) / cell {
                for gx in p.x0 / cell..=(p.x1 - 1) / cell {
                    grid[(gy * cols + gx) as usize].push(k as u32);
                }
            }
        }
        Sheet { w, h, l, chroma, shade, label, pieces, grid, cell, cols, mm, cut }
    }

    /// Is there a remaining piece (for which `f` holds) within rx/ry of piece k?
    fn near(&self, k: usize, rx: f32, ry: f32, f: impl Fn(&Piece) -> bool) -> bool {
        let p = &self.pieces[k];
        let (x0, x1) = (p.x0 as f32 - rx, p.x1 as f32 + rx);
        let (y0, y1) = (p.y0 as f32 - ry, p.y1 as f32 + ry);
        self.around(x0, y0, x1, y1).any(|j| {
            let q = &self.pieces[j];
            j != k && !q.gone && (q.x0 as f32) < x1 && (q.x1 as f32) > x0 && (q.y0 as f32) < y1 && (q.y1 as f32) > y0 && f(q)
        })
    }

    /// Pieces in the grid cells of an area (some may come twice).
    fn around(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> impl Iterator<Item = usize> + '_ {
        let rows = self.grid.len() as i32 / self.cols;
        let c = |v: f32, n: i32| (v.max(0.0) as i32 / self.cell).min(n - 1);
        let (gx0, gx1, gy0, gy1) = (c(x0, self.cols), c(x1, self.cols), c(y0, rows), c(y1, rows));
        (gy0..=gy1).flat_map(move |gy| (gx0..=gx1).flat_map(move |gx| self.grid[(gy * self.cols + gx) as usize].iter().map(|k| *k as usize)))
    }

    /// Part of a dotted line: more dots at the same distance in one row or column.
    fn in_series(&self, k: usize) -> bool {
        let (p, mm) = (&self.pieces[k], self.mm);
        let reach = 13.0 * mm;
        for vertical in [false, true] {
            let (x, y) = (p.cx(), p.cy());
            let (rx, ry) = if vertical { (mm, reach) } else { (reach, mm) };
            let d: Vec<f32> = self
                .around(x - rx, y - ry, x + rx, y + ry)
                .filter(|j| *j != k)
                .map(|j| &self.pieces[j])
                .filter(|q| q.w().max(q.h()) <= 3.0 * mm)
                .map(|q| if vertical { (q.cx() - x, q.cy() - y) } else { (q.cy() - y, q.cx() - x) })
                .filter(|(off, along)| off.abs() <= 0.2 * mm && along.abs() <= reach && along.abs() > 1.0)
                .map(|v| v.1)
                .collect();
            let hit = |t: f32| d.iter().any(|v| (v - t).abs() <= 0.2 * mm);
            if d.iter().filter(|e| e.abs() <= 6.0 * mm).any(|e| hit(2.0 * e) || hit(-e)) {
                return true;
            }
        }
        false
    }

    /// The black wedge where the sheet ends inside the scan. A line of even thickness with paper
    /// on both sides is printed.
    fn paper_edges(&mut self) -> usize {
        let (w, h, mm) = (self.w as f32, self.h as f32, self.mm);
        let hits: Vec<usize> = (0..self.pieces.len())
            .filter(|k| {
                let p = &self.pieces[*k];
                let fits = |along: f32, thick: f32, far: f32| {
                    along >= 12.0 * mm && thick <= 2.0 * mm && far <= 5.0 * mm && p.area as f32 <= along * 1.2 * mm
                };
                let lying = fits(p.w(), p.h(), (h - p.y0 as f32).min(p.y1 as f32));
                let standing = fits(p.h(), p.w(), (w - p.x0 as f32).min(p.x1 as f32));
                if !p.free() || !(lying || standing) {
                    return false;
                }
                let gap = if lying { (h - p.y1 as f32).min(p.y0 as f32) } else { (w - p.x1 as f32).min(p.x0 as f32) };
                if gap <= 0.5 * mm {
                    return true;
                }
                let (from, to, c0, c1) = if lying { (p.x0, p.x1, p.y0, p.y1) } else { (p.y0, p.y1, p.x0, p.x1) };
                let mut thick: Vec<usize> = (from..to)
                    .map(|z| (c0..c1).filter(|c| self.label[self.index(z as usize, *c, standing)] == *k as u32 + 1).count())
                    .collect();
                thick.sort_unstable();
                let (thin, wide) = (thick[thick.len() / 8], thick[thick.len() * 7 / 8]);
                wide as f32 >= (thin as f32 * 1.7).max(thin as f32 + 0.2 * mm)
            })
            .collect();
        hits.iter().for_each(|k| self.pieces[*k].gone = true);
        hits.len()
    }

    /// Punch holes near the edge of the sheet. Usually a crescent shadow, part of a 5–8 mm
    /// circle; a scanner with a dark lid shows a black disk. Dark ones need their partner
    /// 80 mm away (108 mm in North America).
    fn punch_holes(&mut self, extra: &mut [bool]) -> usize {
        let (w, h, mm) = (self.w as f32, self.h as f32, self.mm);
        let mut found: Vec<(f32, f32, f32, u8, usize)> = Vec::new();
        for (k, p) in self.pieces.iter().enumerate() {
            let (long, short) = (p.w().max(p.h()), p.w().min(p.h()));
            let edge = p.cx().min(w - p.cx()).min(p.cy()).min(h - p.cy());
            if !p.free() || long < 3.5 * mm || long > 8.8 * mm || short < 0.8 * mm || edge > 20.0 * mm {
                continue;
            }
            let mut px = Vec::new();
            for y in p.y0..p.y1 {
                for x in p.x0..p.x1 {
                    let i = y as usize * self.w + x as usize;
                    if self.label[i] == k as u32 + 1 {
                        px.push((x as f64, y as f64, self.l[i]));
                    }
                }
            }
            let part = px.len() as f32 / (p.w() * p.h());
            if p.med <= 150 && long - short < 0.5 * mm && (0.72..0.86).contains(&part) {
                found.push((p.cx(), p.cy(), long / 2.0, p.med, k));
                continue;
            }
            let mut v: Vec<u8> = px.iter().map(|p| p.2).collect();
            v.sort_unstable();
            let lim = v[(v.len() - 1) * 2 / 5];
            let dark: Vec<(f64, f64)> = px.iter().filter(|p| p.2 <= lim).map(|p| (p.0, p.1)).collect();
            let Some((cx, cy, r)) = circle(&dark) else { continue };
            let mm = mm as f64;
            if !(2.2 * mm..=3.8 * mm).contains(&r) {
                continue;
            }
            let dist = |x: f64, y: f64| (x - cx).hypot(y - cy);
            let rms = (dark.iter().map(|(x, y)| (dist(*x, *y) - r).powi(2)).sum::<f64>() / dark.len() as f64).sqrt();
            // A closed outline is a check box or a ring, a shadow covers part of the circle.
            let mut around = [false; 36];
            px.iter().for_each(|p| around[(((p.1 - cy).atan2(p.0 - cx) / std::f64::consts::TAU + 0.5) * 36.0) as usize % 36] = true);
            if around.iter().filter(|a| **a).count() > 26 {
                continue;
            }
            if rms <= 0.35 * mm && px.iter().all(|p| dist(p.0, p.1) <= r + 0.9 * mm) {
                found.push((cx as f32, cy as f32, r as f32, p.med, k));
            }
        }
        let pair = |a: &(f32, f32, f32, u8, usize), b: &(f32, f32, f32, u8, usize)| {
            let (dx, dy) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
            let apart = |d: f32| (d - 80.0 * mm).abs() < 2.0 * mm || (d - 108.0 * mm).abs() < 2.0 * mm;
            (apart(dy) && dx < 2.5 * mm) || (apart(dx) && dy < 2.5 * mm)
        };
        let mut n = 0;
        for c in &found {
            if c.3 <= 150 && !found.iter().any(|o| pair(o, c)) {
                continue;
            }
            let r = c.2 + 0.8 * mm;
            let (mut drop, mut content) = (Vec::new(), false);
            for (k, p) in self.pieces.iter().enumerate().filter(|(_, p)| !p.gone) {
                let (x0, x1, y0, y1) = (p.x0 as f32 - c.0, p.x1 as f32 - c.0, p.y0 as f32 - c.1, p.y1 as f32 - c.1);
                if 0f32.clamp(x0, x1).hypot(0f32.clamp(y0, y1)) >= r {
                    continue;
                }
                let inside = k != c.4 && (x0 + x1).hypot(y0 + y1) / 2.0 < 0.6 * c.2;
                if inside && p.min < 150 {
                    content = true;
                } else if x0.abs().max(x1.abs()).hypot(y0.abs().max(y1.abs())) <= r * 1.45 && !p.kept {
                    drop.push(k);
                } else {
                    content |= p.min < 150;
                }
            }
            if content || drop.is_empty() {
                continue;
            }
            drop.iter().for_each(|k| self.pieces[*k].gone = true);
            for y in (c.1 - r).max(0.0) as usize..((c.1 + r) as usize + 1).min(self.h) {
                for x in (c.0 - r).max(0.0) as usize..((c.0 + r) as usize + 1).min(self.w) {
                    let i = y * self.w + x;
                    extra[i] |= (x as f32 - c.0).hypot(y as f32 - c.1) <= r && self.l[i] >= INK && !self.shade[i] && self.chroma[i] < COLOUR;
                }
            }
            n += 1;
        }
        n
    }

    /// Short printed dashes in the left margin that show where to fold and punch: at most four
    /// on an A4 page, far apart, between 80 and 215 mm. Dashes of a list follow each other closely.
    fn margin_marks(&mut self) -> usize {
        let mm = self.mm;
        if !(280.0..=305.0).contains(&(self.h as f32 / mm)) {
            return 0;
        }
        let hits: Vec<usize> = (0..self.pieces.len())
            .filter(|k| {
                let p = &self.pieces[*k];
                let place = p.x1 as f32 <= 12.0 * mm && (80.0 * mm..=215.0 * mm).contains(&p.cy());
                p.free() && place && (2.0 * mm..=8.0 * mm).contains(&p.w()) && p.h() <= 0.7 * mm
            })
            .collect();
        let close = |k: usize| hits.iter().any(|j| *j != k && (self.pieces[*j].cy() - self.pieces[k].cy()).abs() < 9.0 * mm);
        let writing = |q: &Piece| q.min <= 150 && q.med <= 150 && q.w().max(q.h()) > 0.7 * mm;
        if hits.len() > 4 || hits.iter().any(|k| close(*k)) {
            return 0;
        }
        let hits: Vec<usize> = hits.into_iter().filter(|k| !self.near(*k, 5.0 * mm, 1.5 * mm, writing)).collect();
        hits.iter().for_each(|k| self.pieces[*k].gone = true);
        hits.len()
    }

    /// On grainy paper pale print is in no piece, but around it the page is darker than elsewhere.
    fn pale_print(&self) -> impl Fn(&Piece) -> bool + '_ {
        let (w, h, mm) = (self.w, self.h, self.mm);
        let grain = self.cut < PIECE;
        // Sums of the darkness and the number of the pixels outside the pieces and their soft rims.
        let mut sum = vec![(0u32, 0u32); if grain { (w + 1) * (h + 1) } else { 0 }];
        if grain {
            let taken: Vec<bool> = self.label.iter().map(|k| *k > 0).collect();
            let rim = window(&taken, w, h, (0.2 * mm).ceil() as usize, 0.0);
            for y in 0..h {
                let mut row = (0u32, 0u32);
                for x in 0..w {
                    if !rim[y * w + x] {
                        row = (row.0 + (255 - self.l[y * w + x]) as u32, row.1 + 1);
                    }
                    let up = sum[y * (w + 1) + x + 1];
                    sum[(y + 1) * (w + 1) + x + 1] = (up.0.wrapping_add(row.0), up.1 + row.1);
                }
            }
        }
        let (rx, ry) = ((2.0 * mm) as usize, (1.5 * mm) as usize);
        let mean = move |x: f32, y: f32| {
            let (x, y) = (x as usize, y as usize);
            let (x0, x1, y0, y1) = (x.saturating_sub(rx), (x + rx + 1).min(w), y.saturating_sub(ry), (y + ry + 1).min(h));
            let at = |x: usize, y: usize| sum[y * (w + 1) + x];
            let (a, b, c, d) = (at(x1, y1), at(x0, y0), at(x1, y0), at(x0, y1));
            // The sums may run over, their difference does not.
            let of = |a: u32, b: u32, c: u32, d: u32| a.wrapping_add(b).wrapping_sub(c).wrapping_sub(d);
            let n = of(a.1, b.1, c.1, d.1);
            (n > 0).then(|| of(a.0, b.0, c.0, d.0) as f64 / n as f64)
        };
        let middle = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v.get(v.len() / 2).copied().unwrap_or(0.)
        };
        let mut all: Vec<f64> = if grain {
            (0..40 * 60).filter_map(|i| mean((i % 40) as f32 / 40. * w as f32, (i / 40) as f32 / 60. * h as f32)).collect()
        } else {
            vec![]
        };
        let usual = middle(&mut all);
        let spread = middle(&mut all.iter().map(|v| (v - usual).abs()).collect());
        let limit = usual + (6. * spread).max(2.);
        move |p| grain && mean(p.cx(), p.cy()).is_some_and(|v| v > limit)
    }

    /// Single dots away from any writing.
    fn specks(&mut self) -> usize {
        let mm = self.mm;
        let hits: Vec<usize> = (0..self.pieces.len())
            .filter(|k| self.pieces[*k].free() && self.pieces[*k].w().max(self.pieces[*k].h()) <= DUST * mm)
            .collect();
        if hits.len() > TEXTURE {
            return 0;
        }
        let dot = |q: &Piece| q.w().max(q.h()) <= DUST * mm;
        let pale = self.pale_print();
        let hits: Vec<usize> = hits
            .into_iter()
            .filter(|k| !self.near(*k, 1.6 * mm, 1.2 * mm, |q| q.min <= 215 || !dot(q)) && !self.belongs(*k) && !self.in_series(*k) && !pale(&self.pieces[*k]))
            .collect();
        drop(pale);
        hits.iter().for_each(|k| self.pieces[*k].gone = true);
        hits.len()
    }

    /// A dark dot that is a colon, the dot of an i or a bullet although it stands alone.
    fn belongs(&self, k: usize) -> bool {
        let (p, mm) = (&self.pieces[k], self.mm);
        if p.min >= 150 {
            return false;
        }
        let (x, y) = (p.cx(), p.cy());
        self.around(x - mm, y - 3.0 * mm, x + 12.0 * mm, y + 3.0 * mm).any(|j| {
            let q = &self.pieces[j];
            if j == k || q.gone || q.min >= 170 {
                return false;
            }
            let (dx, dy) = (q.cx() - x, q.cy() - y);
            let twin = q.w().max(q.h()) <= DUST * mm && dx.abs() <= 0.2 * mm && (0.8 * mm..=2.6 * mm).contains(&dy.abs());
            let writing = (1.2 * mm..=6.0 * mm).contains(&q.h());
            let stem = writing && (q.x0 as f32) < x + 0.5 * mm && (q.x1 as f32) > x - 0.5 * mm && (0.0..=2.2 * mm).contains(&(q.y0 as f32 - y));
            let row = writing && (0.0..=12.0 * mm).contains(&(q.x0 as f32 - x)) && (q.y0 as f32) < y && (q.y1 as f32) > y;
            twin || stem || row
        })
    }

    /// Remains of folds: many thin grey pieces of uneven length on one line across the page.
    fn folds(&mut self, vertical: bool, extra: &mut [bool]) -> usize {
        let mm = self.mm;
        let len = if vertical { self.h } else { self.w };
        // (from, to) along the line, (from, to) across it
        let span = |p: &Piece| if vertical { (p.y0, p.y1, p.x0, p.x1) } else { (p.x0, p.x1, p.y0, p.y1) };
        let open: Vec<usize> = (0..self.pieces.len())
            .filter(|k| {
                let p = &self.pieces[*k];
                let (a, b, c, d) = span(p);
                let (ln, t) = ((b - a) as f32, (d - c) as f32);
                p.free() && t <= 1.3 * mm && ln >= 0.5 * mm && ln >= 1.3 * t && p.med > 150 && ln <= 0.4 * len as f32
            })
            .collect();
        // So many are texture; a fold leaves a few hundred at most.
        if open.len() > 20_000 {
            return 0;
        }
        // Per slope: offset, length and number of each piece, by offset.
        let mut lists: Vec<(f32, Vec<(f32, f32, usize)>)> = (0..25)
            .map(|s| {
                let slope = -0.012 + 0.001 * s as f32;
                let mut at: Vec<(f32, f32, usize)> = open
                    .iter()
                    .map(|k| {
                        let (a, b, c, d) = span(&self.pieces[*k]);
                        ((c + d) as f32 / 2.0 - slope * (a + b) as f32 / 2.0, (b - a) as f32, *k)
                    })
                    .collect();
                at.sort_by(|a, b| a.0.total_cmp(&b.0));
                (slope, at)
            })
            .collect();
        let mut n = 0;
        for _ in 0..60 {
            let mut best: (f32, f32, f32, Vec<usize>) = (0.0, 0.0, 0.0, vec![]);
            for (slope, at) in &lists {
                let (mut j, mut sum, mut top) = (0, 0.0, (best.0, 0, 0));
                for i in 0..at.len() {
                    while j < at.len() && at[j].0 <= at[i].0 + 1.1 * mm {
                        sum += at[j].1;
                        j += 1;
                    }
                    if sum > top.0 {
                        top = (sum, i, j);
                    }
                    sum -= at[i].1;
                }
                if top.2 > 0 {
                    let part = &at[top.1..top.2];
                    best = (top.0, *slope, (part[0].0 + part[part.len() - 1].0) / 2.0, part.iter().map(|v| v.2).collect());
                }
            }
            let (total, slope, offset, members) = best;
            if total < 0.07 * len as f32 || members.len() < 5 {
                break;
            }
            let taken: std::collections::HashSet<usize> = members.iter().copied().collect();
            lists.iter_mut().for_each(|(_, at)| at.retain(|v| !taken.contains(&v.2)));
            let line: Vec<i32> = (0..len).map(|z| (slope * z as f32 + offset).round() as i32).collect();
            if self.is_fold(&members, total, &line, vertical) {
                self.erase_fold(&line, vertical, extra);
                n += 1;
            }
        }
        n
    }

    fn index(&self, along: usize, acr: i32, vertical: bool) -> usize {
        let lim = if vertical { self.w } else { self.h } as i32 - 1;
        let a = acr.clamp(0, lim) as usize;
        if vertical {
            along * self.w + a
        } else {
            a * self.w + along
        }
    }

    fn is_fold(&self, members: &[usize], total: f32, line: &[i32], vertical: bool) -> bool {
        let (mm, len) = (self.mm, line.len());
        let mut seg: Vec<(i32, i32)> =
            members.iter().map(|k| &self.pieces[*k]).map(|p| if vertical { (p.y0, p.y1) } else { (p.x0, p.x1) }).collect();
        seg.sort_unstable();
        let reach = (seg.iter().map(|s| s.1).max().unwrap() - seg[0].0) as f32;
        let mut parts = [false; 8];
        seg.iter().for_each(|s| parts[(((s.0 + s.1) as usize / 2) * 8 / len).min(7)] = true);
        let count = seg.len() as f32;
        let mean = total / count;
        let dev = (seg.iter().map(|s| ((s.1 - s.0) as f32 - mean).powi(2)).sum::<f32>() / count).sqrt();
        let (mut grey, mut area) = (0.0, 0.0);
        for p in members.iter().map(|k| &self.pieces[*k]) {
            grey += p.med as f32 * p.area as f32;
            area += p.area as f32;
        }
        if reach < 0.45 * len as f32 || parts.iter().filter(|b| **b).count() < 4 || dev <= 0.3 * mean || grey <= 175.0 * area {
            return false;
        }
        // A row of pale small print: as many letters as candidate pieces.
        let letters = self
            .pieces
            .iter()
            .filter(|p| p.med > 150 && !p.gone)
            .filter(|p| {
                let (a, b, c, d) = if vertical { (p.y0, p.y1, p.x0, p.x1) } else { (p.x0, p.x1, p.y0, p.y1) };
                let (ln, t, at) = ((b - a) as f32, (d - c) as f32, line[((a + b) / 2) as usize]);
                c - 2 <= at && at <= d + 2 && (0.9 * mm..=3.5 * mm).contains(&t) && ln >= 0.4 * t && ln < 1.3 * t
            })
            .count();
        if letters * 2 > seg.len().max(10) {
            return false;
        }
        // A pale rule in fragments: almost continuous and straight to the pixel, unlike a crease.
        let (from, to) = (seg[0].0 as usize, (seg[0].0 + reach as i32) as usize);
        let side = (1.2 * mm) as i32;
        let row: Vec<Option<i32>> = (from..to)
            .map(|z| {
                let v = |d: i32| self.l[self.index(z, line[z] + d, vertical)];
                (-side..=side).min_by_key(|d| v(*d)).filter(|d| v(*d) < 252).map(|d| line[z] + d)
            })
            .collect();
        let step_by = (2.0 * mm) as usize;
        let (mut near, mut all) = (0usize, 0usize);
        for part in row.chunks(step_by.max(8)) {
            let mut v: Vec<i32> = part.iter().flatten().copied().collect();
            all += part.len();
            v.sort_unstable();
            if let Some(mid) = v.get(v.len() / 2) {
                near += v.iter().filter(|x| (**x - mid).abs() <= 1).count();
            }
        }
        if near as f32 >= 0.94 * all as f32 {
            return false;
        }
        // Evenly spaced pieces are printed.
        let mut step: Vec<f32> = seg.windows(2).map(|s| (s[1].0 - s[0].0) as f32).filter(|d| *d > 1.0).collect();
        step.sort_by(f32::total_cmp);
        if step.is_empty() {
            return false;
        }
        let mid = step[step.len() / 2];
        if step.iter().filter(|d| (**d - mid).abs() <= (0.15 * mid).max(1.5)).count() * 2 >= step.len() {
            return false;
        }
        // So is a pattern that repeats along the line (dashed cut line). Taken from the pixels:
        // the pieces chosen so far may be only every other dash.
        let r = (1.2 * mm) as i32;
        let mut v: Vec<f32> =
            (0..len).map(|z| (-r..=r).any(|d| self.l[self.index(z, line[z] + d, vertical)] < 215) as u8 as f32).collect();
        let avg = v.iter().sum::<f32>() / len as f32;
        v.iter_mut().for_each(|x| *x -= avg);
        let last = ((8.0 * mm) as usize).min(len / 4);
        let corr: Vec<f32> = (0..2 * last + 4).map(|d| v[..len - d].iter().zip(&v[d..]).map(|(a, b)| a * b).sum()).collect();
        let top = |a: usize, b: usize| corr[a..=b].iter().cloned().fold(f32::MIN, f32::max);
        let mut low = f32::MAX;
        for d in 1..last {
            if d as f32 >= mm && top(d - 1, d + 1).min(top(2 * d - 2, 2 * d + 2)) - low >= 0.45 * corr[0].max(1e-6) {
                return false;
            }
            low = low.min(corr[d]);
        }
        // White paper on both sides; the border of a grey box is no fold.
        for side in [-1, 1] {
            let mut hist = [0usize; 256];
            for d in (1.6 * mm) as i32..=(2.5 * mm) as i32 {
                (0..len).for_each(|z| hist[self.l[self.index(z, line[z] + side * d, vertical)] as usize] += 1);
            }
            if hist[..250].iter().sum::<usize>() > hist[250..].iter().sum::<usize>() {
                return false;
            }
        }
        let d = (3.0 * mm) as i32;
        let shaded = [-d, 0, d].iter().map(|d| (0..len).filter(|z| self.shade[self.index(*z, line[*z] + d, vertical)]).count()).sum::<usize>();
        shaded as f32 <= 0.03 * 3.0 * len as f32 || total >= 0.3 * len as f32
    }

    fn erase_fold(&mut self, line: &[i32], vertical: bool, extra: &mut [bool]) {
        let (mm, len) = (self.mm, line.len());
        // Taller than a crease and no longer than high: pale writing.
        let letter = |p: &Piece| {
            let (ln, t) = if vertical { (p.h(), p.w()) } else { (p.w(), p.h()) };
            t >= 1.4 * mm && ln <= 1.3 * t
        };
        // Whole pieces on the line, and faint smudges beside it.
        let mut hits = Vec::new();
        for (k, p) in self.pieces.iter().enumerate().filter(|(_, p)| p.free()) {
            let (a, b, c, d) = if vertical { (p.y0, p.y1, p.x0, p.x1) } else { (p.x0, p.x1, p.y0, p.y1) };
            let at = line[((a + b) / 2) as usize];
            let (lo, hi) = ((c - at).abs() as f32, (d - at).abs() as f32);
            let (ln, t) = ((b - a) as f32, (d - c) as f32);
            let on_line = lo.max(hi) <= 1.2 * mm && t <= 1.3 * mm && p.med > 150 && (p.min > 60 || t <= 0.6 * mm);
            let smudge = lo.max(hi) <= 3.6 * mm && p.min > 195 && !letter(p);
            let crease = lo.max(hi) <= 0.8 * mm && t <= 0.6 * mm && (2.5 * mm..=9.0 * mm).contains(&ln) && !self.solid(a, b, c, d, vertical);
            if !(on_line || smudge || crease) {
                continue;
            }
            // Dots and hyphens of writing that the fold runs through.
            if p.w() <= 1.2 * mm && p.min < 195 && self.near(k, 0.8 * mm, 0.6 * mm, |q| q.h() >= 1.4 * mm && q.min < 185) {
                continue;
            }
            if p.min < 60 && self.dash(a, b, c, d, vertical) || self.enclosed(((a + b) / 2) as usize, (c + d) / 2, k + 1, extra, vertical) {
                continue;
            }
            hits.push(k);
        }
        hits.iter().for_each(|k| self.pieces[*k].gone = true);

        // Dark crease pieces grown onto letters: long, thin and exactly on the line.
        let r = (0.6 * mm) as i32;
        for d in -r..=r {
            let mut z = 0;
            while z < len {
                let start = z;
                while z < len && self.l[self.index(z, line[z] + d, vertical)] < 200 {
                    z += 1;
                }
                let at = line[start.min(len - 1)] + d;
                if (2.5 * mm..=9.0 * mm).contains(&((z - start) as f32)) && !self.solid(start as i32, z as i32, at - 2, at + 3, vertical) {
                    for q in start..z {
                        let dark = |d: i32| d.abs() <= r && self.l[self.index(q, line[q] + d, vertical)] < 200;
                        let (mut a, mut b) = (d, d);
                        while dark(a - 1) {
                            a -= 1;
                        }
                        while dark(b + 1) {
                            b += 1;
                        }
                        if (b - a + 1) as f32 <= 0.45 * mm {
                            for e in a..=b {
                                let i = self.index(q, line[q] + e, vertical);
                                if self.enclosed(q, line[q] + e, 0, extra, vertical) {
                                    continue;
                                }
                                extra[i] |= !self.shade[i] && self.chroma[i] < COLOUR;
                            }
                        }
                    }
                }
                z += 1;
            }
        }

        // Grey between and on the letters: everything light in the band that is not next to ink.
        let band = (1.2 * mm) as i32;
        let zone = (3.5 * mm) as i32;
        let width = (2 * zone + 1) as usize;
        // Light pixels of a wider zone, as an image of its own: along × across.
        let mut faint = vec![false; len * width];
        // Upright strokes of pale writing: high, narrow and nowhere dark.
        let grey = |z: i32, d: i32| z >= 0 && z < len as i32 && (INK..PIECE).contains(&self.l[self.index(z as usize, line[z as usize] + d, vertical)]);
        let mut pale = vec![false; len];
        for z in 0..len as i32 {
            let mut run = 0;
            for d in -zone..=zone {
                run = if grey(z, d) { run + 1 } else { 0 };
                let narrow = || {
                    let left = (1..=band).take_while(|e| grey(z - e, d)).count();
                    let right = (1..=band).take_while(|e| grey(z + e, d)).count();
                    (left + right + 1) as f32 <= 0.6 * mm
                };
                if run as f32 >= 1.4 * mm && narrow() {
                    let reach = (1.5 * mm) as usize;
                    pale[(z as usize).saturating_sub(reach)..(z as usize + reach + 1).min(len)].fill(true);
                    break;
                }
            }
        }
        for z in 0..len {
            // A pale rule crossing the fold goes on at both ends of the band.
            let through = |d: i32| (z.saturating_sub(1)..=(z + 1).min(len - 1)).any(|q| self.l[self.index(q, line[z] + d, vertical)] < 247);
            let crossing = through(-band - 2) && through(-band - 5) && through(band + 2) && through(band + 5);
            for d in -zone..=zone {
                let pos = line[z] + d;
                if pos < 0 || pos >= if vertical { self.w } else { self.h } as i32 {
                    continue;
                }
                let i = self.index(z, pos, vertical);
                let pale = (pale[z] && self.l[i] < PIECE) || self.label[i] > 0 && letter(&self.pieces[self.label[i] as usize - 1]);
                if crossing || pale || self.l[i] < INK || self.l[i] >= 254 || self.shade[i] || self.chroma[i] >= COLOUR || self.near_ink(i, extra) || self.enclosed(z, pos, 0, extra, vertical) {
                    continue;
                }
                if d.abs() <= band {
                    extra[i] = true;
                }
                faint[(d + zone) as usize * len + z] = self.l[i] >= 200;
            }
        }
        // Shadow patches that start at the fold and end within the zone.
        let mut patches = Vec::new();
        groups(&faint, len, width, |g, b| {
            let (from, to) = ((zone - band) as usize, (zone + band) as usize);
            if b[1] <= to && b[3] > from && b[1] > 0 && b[3] < width {
                patches.extend_from_slice(g);
            }
        });
        for g in patches {
            let (z, d) = (g % len, (g / len) as i32 - zone);
            let i = self.index(z, line[z] + d, vertical);
            extra[i] = true;
        }
    }

    /// Contains a stroke of at least 1.2 mm that is black up to two sharp ends.
    fn dash(&self, a: i32, b: i32, c: i32, d: i32, vertical: bool) -> bool {
        let len = if vertical { self.h } else { self.w } as i32;
        let v: Vec<u8> = ((a - 4).max(0)..(b + 4).min(len)).map(|z| (c..d).map(|e| self.l[self.index(z as usize, e, vertical)]).min().unwrap_or(255)).collect();
        let mut i = 0;
        while i < v.len() {
            let from = i;
            while i < v.len() && v[i] < 60 {
                i += 1;
            }
            let sharp = from >= 3 && i + 2 < v.len() && v[from - 3] > 150 && v[i + 2] > 150;
            let first = (a - 4).max(0);
            if sharp && (i - from) as f32 >= 1.2 * self.mm && self.straight(first + from as i32, first + i as i32, c, d, vertical) {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Upper and lower side of a stroke run along the pixel rows; those of a crease wander.
    fn straight(&self, a: i32, b: i32, c: i32, d: i32, vertical: bool) -> bool {
        let dark = |z: i32, e: &i32| self.l[self.index(z as usize, *e, vertical)] < 130;
        let mut sides: [Vec<i32>; 2] = Default::default();
        for z in a..b {
            if let (Some(from), Some(to)) = ((c..d).find(|e| dark(z, e)), (c..d).rev().find(|e| dark(z, e))) {
                sides[0].push(from);
                sides[1].push(to);
            }
        }
        sides.iter().all(|side| {
            let mut v = side.clone();
            v.sort_unstable();
            let Some(mid) = v.get(v.len() / 2) else { return false };
            let off = |t: i32| side.iter().filter(|x| (**x - mid).abs() > t).count() as f32;
            off(0) <= 0.3 * side.len() as f32 && off(1) <= 0.05 * side.len() as f32
        })
    }

    /// Inside a letter or halftone: ink that stays on both sides across the fold.
    fn enclosed(&self, along: usize, acr: i32, own: usize, gone: &[bool], vertical: bool) -> bool {
        let reach = (0.7 * self.mm) as i32;
        let lim = if vertical { self.w } else { self.h } as i32;
        [-1, 1].iter().all(|side| {
            (1..=reach).map(|e| acr + side * e).filter(|x| (0..lim).contains(x)).any(|x| {
                let i = self.index(along, x, vertical);
                let k = self.label[i] as usize;
                self.l[i] < INK && !gone[i] && k != own && !self.pieces[k - 1].gone
            })
        })
    }

    /// Evenly dark from end to end: a printed dash or rule. A crease fades in and out.
    fn solid(&self, a: i32, b: i32, c: i32, d: i32, vertical: bool) -> bool {
        let mut v: Vec<u8> = (a..b).map(|z| (c..d).map(|e| self.l[self.index(z as usize, e, vertical)]).min().unwrap_or(255)).collect();
        v.sort_unstable();
        !v.is_empty() && self.straight(a, b, c, d, vertical) && v[v.len() / 2] < 100 && v[v.len() * 9 / 10] <= v[v.len() / 2].saturating_add(30)
    }

    /// Ink that stays within two pixels: the soft rim of a letter.
    fn near_ink(&self, i: usize, gone: &[bool]) -> bool {
        let (x, y) = (i % self.w, i / self.w);
        (y.saturating_sub(2)..=(y + 2).min(self.h - 1)).any(|yy| {
            (x.saturating_sub(2)..=(x + 2).min(self.w - 1)).any(|xx| {
                let j = yy * self.w + xx;
                self.l[j] < INK && !gone[j] && !(self.label[j] > 0 && self.pieces[self.label[j] as usize - 1].gone)
            })
        })
    }
}

/// Least-squares circle through points: centre and radius.
fn circle(p: &[(f64, f64)]) -> Option<(f64, f64, f64)> {
    if p.len() < 20 {
        return None;
    }
    let n = p.len() as f64;
    let (mx, my) = (p.iter().map(|q| q.0).sum::<f64>() / n, p.iter().map(|q| q.1).sum::<f64>() / n);
    let (mut suu, mut svv, mut suv, mut su, mut sv) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (x, y) in p {
        let (u, v) = (x - mx, y - my);
        let q = u * u + v * v;
        suu += u * u;
        svv += v * v;
        suv += u * v;
        su += u * q;
        sv += v * q;
    }
    let det = suu * svv - suv * suv;
    if det.abs() < 1e-6 * (suu + svv).powi(2) {
        return None;
    }
    let (a, b) = ((su * svv - sv * suv) / det / 2.0, (sv * suu - su * suv) / det / 2.0);
    Some((mx + a, my + b, (a * a + b * b + (suu + svv) / n).sqrt()))
}

/// Remove the remains chosen in `o`. Pages that are not white paper are left alone.
pub fn clean(img: &mut RgbImage, dpi: f32, o: Options) -> Report {
    let mut rep = Report::default();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mm = dpi / 25.4;
    if !(o.folds || o.holes || o.edges || o.specks) || !(100.0..=1300.0).contains(&dpi) || (w.min(h) as f32) < 40.0 * mm || w * h > 80_000_000 {
        return rep;
    }
    // Paper colour: the most frequent brightness and the mean colour at it.
    let mut hist = [0usize; 256];
    let luma = |p: &Rgb<u8>| ((p.0[0] as u32 * 299 + p.0[1] as u32 * 587 + p.0[2] as u32 * 114) / 1000) as usize;
    img.pixels().for_each(|p| hist[luma(p)] += 1);
    let paper = (0..256).max_by_key(|v| hist[*v]).unwrap();
    if paper < 235 || hist[paper - 3..].iter().sum::<usize>() * 10 < w * h * 4 {
        return rep;
    }
    let mut sum = [0u64; 3];
    img.pixels().filter(|p| luma(p) == paper).for_each(|p| (0..3).for_each(|c| sum[c] += p.0[c] as u64));
    let colour = Rgb(sum.map(|s| ((s + hist[paper] as u64 / 2) / hist[paper] as u64) as u8));

    let mut s = Sheet::new(img, 255 - paper as u8, mm);
    let mut extra = vec![false; w * h];
    if o.edges {
        rep.edges = s.paper_edges();
    }
    if o.holes {
        rep.holes = s.punch_holes(&mut extra);
    }
    if o.folds {
        rep.folds = s.folds(false, &mut extra) + s.folds(true, &mut extra);
    }
    if o.holes {
        rep.marks = s.margin_marks();
    }
    if o.specks {
        rep.specks = s.specks();
    }
    let gone: Vec<bool> = (0..w * h).map(|i| extra[i] || (s.label[i] > 0 && s.pieces[s.label[i] as usize - 1].gone)).collect();
    if !gone.contains(&true) {
        return rep;
    }
    // Take the soft rim of what goes along.
    let rim = window(&gone, w, h, 2, 0.0);
    for (i, p) in img.pixels_mut().enumerate() {
        if gone[i] || (rim[i] && s.l[i] >= s.cut.min(200) && s.chroma[i] < COLOUR && !s.shade[i] && !s.near_ink(i, &gone)) {
            *p = colour;
        }
    }
    rep
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Options = Options { folds: true, holes: true, edges: true, specks: true };

    fn rect(img: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, v: u8) {
        for yy in y..y + h {
            for xx in x..x + w {
                img.put_pixel(xx, yy, Rgb([v; 3]));
            }
        }
    }

    /// A4 at 150 dpi with lines of "letters".
    fn page() -> RgbImage {
        let mut img = RgbImage::from_pixel(1240, 1754, Rgb([255; 3]));
        for line in 0..12 {
            let mut x = 140;
            for k in 0..60u32 {
                let wide = 7 + (k * k * 7 + line * 5) % 9;
                rect(&mut img, x, 200 + line * 30, 3, 14, 10);
                rect(&mut img, x, 200 + line * 30, wide, 2, 10);
                x += wide + if k % 7 == line % 7 { 12 } else { 4 };
            }
        }
        img
    }

    /// Pieces of uneven length and distance.
    fn crease(img: &mut RgbImage, y: u32) {
        let (mut x, mut k) = (20, 7u32);
        while x < 1180 {
            k = (k * 37 + 11) % 101;
            rect(img, x, y + k % 2, 6 + k / 2, 2, 190 + (k % 40) as u8);
            x += 14 + k / 2 + (k * 13) % 47;
        }
    }

    fn arc(img: &mut RgbImage, cx: f32, cy: f32) {
        for k in 0..600 {
            let a = std::f32::consts::PI * (1.0 + k as f32 / 600.0);
            for (d, v) in [(0.0, 60), (1.0, 170), (2.0, 215)] {
                let (x, y) = (cx + (17.0 - d) * a.cos(), cy + (17.0 - d) * a.sin());
                img.put_pixel(x as u32, y as u32, Rgb([v; 3]));
            }
        }
    }

    #[test]
    fn removes_scan_remains_and_nothing_else() {
        let clean_page = page();
        let mut img = clean_page.clone();
        crease(&mut img, 900);
        arc(&mut img, 50.0, 640.0);
        arc(&mut img, 50.0, 1112.5);
        rect(&mut img, 20, 610, 24, 2, 0);
        rect(&mut img, 5, 1738, 300, 2, 5);
        rect(&mut img, 5, 1740, 150, 3, 5);
        rect(&mut img, 700, 1300, 2, 2, 180);
        let r = clean(&mut img, 150.0, ALL);
        assert_eq!((r.folds, r.holes, r.marks, r.edges), (1, 2, 1, 1), "{r:?}");
        let left = img.pixels().zip(clean_page.pixels()).filter(|(a, b)| a != b).count();
        assert_eq!(left, 0);
    }

    #[test]
    fn black_holes_need_their_partner() {
        let disk = |img: &mut RgbImage, y: f32| {
            for (x, py) in (0..36 * 36).map(|i| (i % 36, i / 36)) {
                if (x as f32 - 17.5).hypot(py as f32 - 17.5) <= 17.5 {
                    img.put_pixel(x + 50, py + y as u32, Rgb([60; 3]));
                }
            }
        };
        let clean_page = page();
        let mut img = clean_page.clone();
        disk(&mut img, 640.0);
        assert_eq!(clean(&mut img, 150.0, ALL).holes, 0, "a single one may be a bullet");
        disk(&mut img, 640.0 + 472.0);
        assert_eq!(clean(&mut img, 150.0, ALL).holes, 2);
        assert!(img == clean_page);
    }

    /// Pale print on grainy paper is not in the pieces: its darkest dots are no dust.
    #[test]
    fn pale_print_on_grainy_paper_stays() {
        let mut img = page();
        for (x, y) in (0..206).flat_map(|x| (0..290).map(move |y| (x * 6 + 2, y * 6 + 2))) {
            if !(130..700).contains(&x) {
                rect(&mut img, x, y, 1, 1, [222, 205, 190][(x + y) as usize / 6 % 3]);
            }
        }
        for k in 0..18 {
            rect(&mut img, 760 + k * 11, 900, 3, 16, 185);
            rect(&mut img, 760 + k * 11, 900, 8, 3, 185);
            if k % 5 == 2 {
                rect(&mut img, 760 + k * 11 + 1, 892, 3, 3, 140);
            }
        }
        let before = img.clone();
        clean(&mut img, 150.0, ALL);
        for (x, y) in (755..965).flat_map(|x| (888..920).map(move |y| (x, y))) {
            assert_eq!(img.get_pixel(x, y), before.get_pixel(x, y), "{x} {y}");
        }
    }

    /// A coloured printed picture is no grain: a fold elsewhere is still removed.
    #[test]
    fn printed_picture_is_no_grain() {
        let mut img = page();
        for (x, y) in (0..250).flat_map(|x| (0..150).map(move |y| (120 + x * 4, 1050 + y * 4))) {
            for (a, b) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                img.put_pixel(x + a, y + b, Rgb([40, 150, 210]));
            }
        }
        crease(&mut img, 900);
        assert_eq!(clean(&mut img, 150.0, ALL).folds, 1);
    }

    /// Recycled paper: tens of thousands of faint dots, and dust among them.
    #[test]
    fn dust_on_grainy_paper() {
        let mut img = page();
        for (x, y) in (0..206).flat_map(|x| (0..290).map(move |y| (x * 6 + 2, y * 6 + 2))) {
            if img.get_pixel(x, y).0[0] == 255 && !(130..700).contains(&x) {
                rect(&mut img, x, y, 1 + (x + y) % 2, 1, [222, 205, 190][(x + y) as usize / 6 % 3]);
            }
        }
        let before = img.clone();
        for (x, y) in [(850, 700), (1003, 911), (920, 1402)] {
            rect(&mut img, x, y, 3, 3, 120);
        }
        let hole = |x: u32, y: u32| [640, 1112].iter().any(|top| (x as f32 - 67.5).hypot(y as f32 - *top as f32 - 17.5) <= 17.5);
        img.enumerate_pixels_mut().filter(|(x, y, _)| hole(*x, *y)).for_each(|(_, _, p)| *p = Rgb([60; 3]));
        // A grain that touches things.
        rect(&mut img, 84, 655, 9, 2, 222);
        rect(&mut img, 853, 701, 5, 1, 222);
        let r = clean(&mut img, 150.0, ALL);
        assert_eq!((r.specks, r.holes), (3, 2));
        for (x, y) in [(850, 700), (1003, 911), (920, 1402)] {
            assert!(img.get_pixel(x + 1, y + 1).0[0] > 200);
        }
        let changed = img.pixels().zip(before.pixels()).filter(|(a, b)| a != b).count();
        let hole_area = 2 * 48 * 48;
        assert!(changed < 3 * 60 + hole_area, "{changed}: the paper and the print stay");
    }

    #[test]
    fn fold_through_text_keeps_the_letters() {
        let mut clean_page = page();
        rect(&mut clean_page, 600, 255, 640, 25, 255);
        let mut img = clean_page.clone();
        crease(&mut img, 267);
        for (a, b) in img.pixels_mut().zip(clean_page.pixels()) {
            *a = Rgb([a.0[0].min(b.0[0]); 3]);
        }
        assert_eq!(clean(&mut img, 150.0, ALL).folds, 1);
        for (a, b) in img.pixels().zip(clean_page.pixels()) {
            assert!(b.0[0] > 100 || a == b, "letter damaged");
        }
    }

    #[test]
    fn print_is_unchanged() {
        // Dashed and dotted lines, a rule, a grey table header, a coloured line, a page number.
        let mut img = page();
        for k in 0..70 {
            rect(&mut img, 20 + k * 17, 700, 9, 2, 180);
            rect(&mut img, 20 + k * 17, 800, 2, 2, 100);
        }
        rect(&mut img, 100, 900, 1000, 2, 120);
        rect(&mut img, 100, 1000, 1000, 40, 238);
        for x in (110..1000).step_by(90) {
            rect(&mut img, x, 1010, 40, 3, 60);
        }
        for x in (100..1100).filter(|x| x % 37 < 20) {
            img.put_pixel(x, 1100, Rgb([255, 190, 160]));
            img.put_pixel(x, 1101, Rgb([255, 190, 160]));
        }
        rect(&mut img, 610, 1650, 6, 14, 20);
        rect(&mut img, 300, 1200, 1, 60, 230);
        let before = img.clone();
        let r = clean(&mut img, 150.0, ALL);
        let changed = img.pixels().zip(before.pixels()).filter(|(a, b)| a != b).count();
        assert_eq!((changed, r), (0, Report::default()));
    }

    fn frame(img: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, t: u32, v: u8) {
        rect(img, x, y, w, t, v);
        rect(img, x, y + h - t, w, t, v);
        rect(img, x, y, t, h, v);
        rect(img, x + w - t, y, t, h, v);
    }

    #[test]
    fn small_print_details_stay() {
        let mut img = page();
        // Check boxes 80 mm apart near the edge, grey and black, one with a cross.
        for (y, v) in [(620, 170), (700, 20), (1172, 20)] {
            frame(&mut img, 60, y, 27, 27, 2, v);
            rect(&mut img, 70, y + 12, 8, 3, 20);
        }
        // List dashes in the margin, a colon between tabs, a small bullet.
        for k in 0..8 {
            rect(&mut img, 52, 1220 + k * 30, 14, 2, 20);
            rect(&mut img, 130, 1212 + k * 30, 3, 14, 20);
        }
        rect(&mut img, 700, 1250, 3, 3, 20);
        rect(&mut img, 700, 1259, 3, 3, 20);
        rect(&mut img, 900, 1306, 3, 3, 20);
        rect(&mut img, 940, 1300, 3, 14, 20);
        // Letterhead line close to the edge.
        rect(&mut img, 0, 20, 1240, 3, 10);
        let before = img.clone();
        clean(&mut img, 150.0, ALL);
        let changed = img.pixels().zip(before.pixels()).filter(|(a, b)| a != b).count();
        assert_eq!(changed, 0);
    }

    #[test]
    fn print_on_a_fold_stays() {
        // A dash on the fold, a pale table and pale letters next to it.
        let mut clean_page = page();
        rect(&mut clean_page, 300, 900, 23, 2, 10);
        frame(&mut clean_page, 500, 911, 400, 300, 2, 208);
        for k in 0..6 {
            rect(&mut clean_page, 1000 + k * 16, 893, 2, 14, 185);
            rect(&mut clean_page, 1000 + k * 16, 893, 9, 2, 185);
        }
        let mut img = clean_page.clone();
        crease(&mut img, 900);
        for (a, b) in img.pixels_mut().zip(clean_page.pixels()) {
            *a = Rgb([a.0[0].min(b.0[0]); 3]);
        }
        assert_eq!(clean(&mut img, 150.0, ALL).folds, 1);
        let lost = |x0: u32, x1: u32| {
            (885..1215).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|(x, y)| clean_page.get_pixel(*x, *y).0[0] < 220 && img.get_pixel(*x, *y).0[0] > 230).count()
        };
        assert_eq!((lost(300, 323), lost(500, 900), lost(1000, 1100)), (0, 0, 0));
    }

    #[test]
    fn pale_rules_and_footers_are_no_folds() {
        // A hairline that flickers around the threshold, a line of pale small print.
        let mut img = page();
        let mut k = 5u32;
        for x in 100..1140 {
            k = (k * 37 + 11) % 101;
            img.put_pixel(x, 900, Rgb([if (x / 23 + x / 41) % 3 == 0 { 243 } else { 222 + (k % 8) as u8 }; 3]));
        }
        let mut x = 100;
        while x < 1100 {
            k = (k * 37 + 11) % 101;
            let wide = if k % 3 == 0 { 14 + k % 16 } else { 5 };
            frame(&mut img, x, 1500, wide, 7, 1, 180);
            x += wide + 2 + if k % 5 == 0 { 6 } else { 0 };
        }
        let before = img.clone();
        assert_eq!(clean(&mut img, 150.0, ALL).folds, 0);
        assert!(img == before);
    }

    #[test]
    fn noisy_pages_stay_fast() {
        let mut img = RgbImage::from_pixel(1240, 1754, Rgb([255; 3]));
        let mut k = 1u32;
        for _ in 0..60_000 {
            k = k.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            rect(&mut img, (k >> 8) % 1230, (k >> 19) % 1750, 5, 2, 200);
        }
        let t = std::time::Instant::now();
        clean(&mut img, 150.0, ALL);
        assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    }

    #[test]
    fn off_and_coloured_pages_are_untouched() {
        let mut img = page();
        crease(&mut img, 900);
        let before = img.clone();
        assert_eq!(clean(&mut img, 150.0, Options::default()), Report::default());
        assert_eq!(img, before);
        img.pixels_mut().for_each(|p| p.0[2] = p.0[2].min(60));
        let yellow = img.clone();
        clean(&mut img, 150.0, ALL);
        assert_eq!(img, yellow);
    }
}
