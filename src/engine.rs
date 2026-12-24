//! Processes one document: files, page pictures, clean-up, recognition, output files. Page
//! by page, only one page picture is held at a time.

use crate::model::*;
use crate::ocr::{self, PageText};
use crate::pdfin::PdfFile;
use crate::sources::InputFile;
use crate::{cleanup, dict, export, i18n, layout, load, naming, outfile, pdfout, quality, residue, tr};
use image::{imageops, DynamicImage, RgbImage};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Progress of one document, shared with whoever started it: share done (0..1) and stage.
#[derive(Default)]
pub struct Progress {
    inner: std::sync::Mutex<(f32, String)>,
}

impl Progress {
    pub fn set(&self, done: f32, stage: impl Into<String>) {
        if let Ok(mut g) = self.inner.lock() {
            *g = (done.clamp(0.0, 1.0), stage.into());
        }
    }
    pub fn get(&self) -> (f32, String) {
        self.inner.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

pub struct DocJob {
    pub task: Task,
    pub files: Vec<InputFile>,
    /// For the file name patterns: name and extension of the file, or name of the folder.
    pub name: String,
    pub ext: String,
    pub number: i64,
    /// Folder below each output folder (the subfolder the files were in).
    pub rel_dir: PathBuf,
    pub progress: Arc<Progress>,
}

#[derive(Default)]
pub struct DocResult {
    /// Held back for a look by a person, and why.
    pub review: Option<String>,
    pub pages: usize,
    pub warnings: usize,
    pub errors: usize,
    pub outputs: Vec<PathBuf>,
    pub log: Vec<String>,
    pub words: usize,
    pub uncertain_words: usize,
    /// Certainty of the page that was read worst (percent).
    pub lowest: Option<f32>,
}

impl DocResult {
    pub fn error(&mut self, text: impl std::fmt::Display) {
        self.errors += 1;
        self.log.push(i18n::error(text));
    }

    fn warning(&mut self, text: impl std::fmt::Display) {
        self.warnings += 1;
        self.log.push(i18n::warning(text));
    }
}

/// Resolution PDF pages are rendered at, high-resolution scans are reduced to and coarse
/// ones raised to. Measured on noisy scans: from 200 dpi 93.2 → 97.9 % of the words right.
const DPI: f32 = 300.0;
/// Pages count as blank below this share of ink.
/// Pages read with a lower mean certainty (percent) are read a second time.
const RETRY_BELOW: f32 = 88.0;

/// A page on its way through the clean-up.
struct Page {
    img: RgbImage,
    dpi: f32,
    /// The resolution was told by the file and not guessed.
    measured: bool,
    /// The original has only black and white.
    ink: bool,
    /// Size of the sheet in inches where it is not that of the picture: half of a double page.
    sheet: Option<(f32, f32)>,
    /// Its own text, if the page was made on a computer.
    text: Option<String>,
    /// Number in the source, "3a" and "3b" for the halves of a double page.
    label: String,
    /// What was done with it, for the log.
    notes: Vec<String>,
}

/// What is kept of a page once its picture has been dealt with.
struct Sheet {
    label: String,
    text: Option<String>,
    ocr: Option<PageText>,
}

/// The resolution of a picture: as the file says, if that makes a sensible sheet of paper.
/// Programs that know nothing write 72 or 96. Otherwise (false) assume an A4 or Letter page.
fn picture_dpi(w: u32, h: u32, stored: Option<f32>) -> (f32, bool) {
    let short = w.min(h) as f32;
    if let Some(dpi) = stored.filter(|d| (100.0..=1300.0).contains(d) && (1.5..=17.0).contains(&(short / d))) {
        return (dpi, true);
    }
    let dpi = short / 8.27;
    (if (60.0..=1200.0).contains(&dpi) { dpi } else { 300.0 }, false)
}

/// Resolution in the resolution tags of a TIFF file or of the EXIF part of a photo.
fn tiff_dpi(d: &mut tiff::decoder::Decoder<impl std::io::Read + std::io::Seek>) -> Option<f32> {
    use tiff::{decoder::ifd::Value, tags::Tag};
    let x = match d.find_tag(Tag::XResolution).ok()?? {
        Value::Rational(a, b) if b > 0 => a as f32 / b as f32,
        _ => return None,
    };
    let unit = d.find_tag(Tag::ResolutionUnit).ok().flatten().and_then(|v| v.into_u16().ok());
    Some(if unit == Some(3) { x * 2.54 } else { x })
}

/// Resolution stored in the header of a JPEG or PNG file.
fn stored_dpi(path: &Path) -> Option<f32> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(64 * 1024).read_to_end(&mut head).ok()?;
    let be = |at: usize, n: usize| head.get(at..at + n).map(|b| b.iter().fold(0usize, |v, b| v << 8 | *b as usize));
    if head.starts_with(b"\x89PNG") {
        // Pieces of a PNG: length, name, data, checksum. pHYs: dots per metre.
        let mut at = 8;
        while let (Some(length), Some(name)) = (be(at, 4), head.get(at + 4..at + 8)) {
            match name {
                b"pHYs" if be(at + 16, 1) == Some(1) => return Some(be(at + 8, 4)? as f32 * 0.0254),
                b"IDAT" => return None,
                _ => at += length + 12,
            }
        }
    } else if head.starts_with(&[0xff, 0xd8]) {
        let mut at = 2;
        while let (Some(marker), Some(length)) = (be(at, 2), be(at + 2, 2)) {
            let data = at + 4;
            if marker == 0xffe0 && head.get(data..data + 5) == Some(b"JFIF\0") {
                match (be(data + 7, 1)?, be(data + 8, 2)? as f32) {
                    (1, x) if x > 1.0 => return Some(x),
                    (2, x) if x > 1.0 => return Some(x * 2.54),
                    _ => {}
                }
            }
            if marker == 0xffe1 && head.get(data..data + 6) == Some(b"Exif\0\0") {
                return exif_dpi(head.get(data + 6..(at + 2 + length).min(head.len()))?);
            }
            if marker == 0xffda || marker < 0xff00 {
                return None;
            }
            at += 2 + length;
        }
    }
    None
}

/// The same tags in the EXIF part of a photo, which is a small TIFF file without a picture.
fn exif_dpi(d: &[u8]) -> Option<f32> {
    let little = d.starts_with(b"II");
    let int = |at: usize, n: usize| {
        let b = d.get(at..at + n)?;
        let add = |v: usize, b: &u8| v << 8 | *b as usize;
        Some(if little { b.iter().rev().fold(0, add) } else { b.iter().fold(0, add) })
    };
    let start = int(4, 4)?;
    let (mut dpi, mut unit) = (None, 2);
    for at in (0..int(start, 2)?).map(|i| start + 2 + i * 12) {
        match int(at, 2)? {
            0x11a => {
                let value = int(at + 8, 4)?;
                dpi = Some(int(value, 4)? as f32 / int(value + 4, 4)?.max(1) as f32);
            }
            0x128 => unit = int(at + 8, 2)?,
            _ => {}
        }
    }
    dpi.map(|x| if unit == 3 { x * 2.54 } else { x })
}

/// Transparent parts become white paper.
fn on_white(img: DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.into_rgb8();
    }
    let img = img.into_rgba8();
    RgbImage::from_fn(img.width(), img.height(), |x, y| {
        let [r, g, b, a] = img.get_pixel(x, y).0;
        image::Rgb([r, g, b].map(|c| ((c as u32 * a as u32 + 255 * (255 - a as u32) + 127) / 255) as u8))
    })
}

fn scaled(img: &RgbImage, s: f32, filter: imageops::FilterType) -> RgbImage {
    imageops::resize(img, ((img.width() as f32 * s) as u32).max(1), ((img.height() as f32 * s) as u32).max(1), filter)
}

/// The pictures in an image file (several in a multi-page TIFF), one at a time: `f` gets
/// each one with its resolution and whether the file told it, and returns false to stop.
fn each_picture(path: &Path, mut f: impl FnMut(RgbImage, f32, bool) -> bool) -> Result<(), String> {
    use image::{metadata::Orientation, ImageDecoder, ImageFormat};
    let failed = |e: image::ImageError| tr!("the picture cannot be read: {e}", "das Bild kann nicht gelesen werden: {e}");
    let reader = image::ImageReader::open(path).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
    let format = reader.format();
    // A cut-off JPEG still opens, with rows missing at the bottom.
    if format == Some(ImageFormat::Jpeg) && !quality::jpeg_complete(path).map_err(|e| e.to_string())? {
        return Err(tr!("the picture is incomplete, its end is missing", "das Bild ist unvollständig, das Ende fehlt"));
    }
    let mut decoder = reader.into_decoder().map_err(failed)?;
    let mut limits = image::Limits::default();
    limits.reserve(decoder.total_bytes()).map_err(failed)?;
    decoder.set_limits(limits).map_err(failed)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(failed)?;
    img.apply_orientation(orientation);
    let mut f = |img: RgbImage, stored: Option<f32>| {
        let (dpi, measured) = picture_dpi(img.width(), img.height(), stored);
        f(img, dpi, measured)
    };
    if format != Some(ImageFormat::Tiff) {
        f(on_white(img), stored_dpi(path));
        return Ok(());
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut d = tiff::decoder::Decoder::new(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
    if !f(on_white(img), tiff_dpi(&mut d)) {
        return Ok(());
    }
    let mut n = 1;
    while d.more_images() {
        n += 1;
        let page = tr!("page {n} of the TIFF cannot be read", "Seite {n} des TIFF kann nicht gelesen werden");
        let failed = |e: tiff::TiffError| format!("{page}: {e}");
        d.next_image().map_err(failed)?;
        let (w, h) = d.dimensions().map_err(failed)?;
        let color = d.colortype().map_err(failed)?;
        let tiff::decoder::DecodingResult::U8(buf) = d.read_image().map_err(failed)? else { return Err(page) };
        let img = match color {
            tiff::ColorType::RGB(8) => RgbImage::from_raw(w, h, buf),
            tiff::ColorType::RGBA(8) => image::RgbaImage::from_raw(w, h, buf).map(|i| on_white(i.into())),
            tiff::ColorType::Gray(8) => image::GrayImage::from_raw(w, h, buf).map(|i| DynamicImage::ImageLuma8(i).to_rgb8()),
            tiff::ColorType::Gray(1) => {
                let row = w.div_ceil(8) as usize;
                Some(RgbImage::from_fn(w, h, |x, y| {
                    let bit = buf.get(y as usize * row + x as usize / 8).is_some_and(|b| b & (0x80 >> (x % 8)) != 0);
                    image::Rgb([if bit { 255 } else { 0 }; 3])
                }))
            }
            _ => None,
        };
        if !f(img.ok_or(page)?, tiff_dpi(&mut d)) {
            break;
        }
    }
    Ok(())
}

/// Remove dark scanner borders around the page: up to a quarter per side, evenly dark, and
/// with bright paper right behind. A dark page, a dark heading with white letters and a
/// coloured bar stay.
fn crop_page_edges(img: RgbImage) -> RgbImage {
    let g = imageops::grayscale(&img);
    let (w, h) = g.dimensions();
    // Mean brightness of a line and how often it changes between dark and bright.
    let look = |line: &mut dyn Iterator<Item = u8>| {
        let (mut sum, mut n, mut changes, mut bright) = (0u32, 0u32, 0, false);
        for v in line {
            sum += v as u32;
            n += 1;
            if (v > 128) != bright {
                bright = !bright;
                changes += 1;
            }
        }
        (sum / n.max(1), changes)
    };
    let border = |size: u32, line: &dyn Fn(u32) -> (u32, i32)| {
        let n = (0..size / 4).take_while(|i| matches!(line(*i), (mean, changes) if mean < 70 && changes <= 3)).count() as u32;
        let paper = n < size / 4 && (n..n + size / 25).any(|i| line(i).0 > 130);
        if paper { n } else { 0 }
    };
    let col = |x: u32| look(&mut (0..h).step_by(2).map(|y| g.get_pixel(x, y).0[0]));
    let row = |y: u32| look(&mut (0..w).step_by(2).map(|x| g.get_pixel(x, y).0[0]));
    let (mut x0, mut x1) = (border(w, &col), w - border(w, &|i| col(w - 1 - i)));
    let (mut y0, mut y1) = (border(h, &row), h - border(h, &|i| row(h - 1 - i)));
    // The lid of a scanner is black or grey, at most a little tinted. A narrow coloured bar beside the paper is printed,
    // unless it goes round a corner or shows at the left and at the right, as the table under a sheet does.
    let coloured = |line: &mut dyn Iterator<Item = &image::Rgb<u8>>| {
        let (mut all, mut n) = (0usize, 0usize);
        for p in line {
            all += 1;
            let (most, least) = (*p.0.iter().max().unwrap() as u32, *p.0.iter().min().unwrap() as u32);
            n += (most >= 50 && (most - least) * 10 >= most * 4) as usize;
        }
        n * 10 >= all * 8
    };
    // The last two lines may be blurred.
    let strip = |n: u32, line: &dyn Fn(u32) -> bool| (0..n.saturating_sub(2)).rev().take_while(|i| line(*i)).count() as u32;
    let col = |x: u32| coloured(&mut (0..h).step_by(2).map(|y| img.get_pixel(x, y)));
    let row = |y: u32| coloured(&mut (0..w).step_by(2).map(|x| img.get_pixel(x, y)));
    let (left, right) = (strip(x0, &col), strip(w - x1, &|i| col(w - 1 - i)));
    let (top, bottom) = (strip(y0, &row), strip(h - y1, &|i| row(h - 1 - i)));
    // The table may be too bright at the other side to be found as a border.
    let narrow = |line: &dyn Fn(u32) -> bool| ((w / 200).max(4)..=w / 15).contains(&((1..=w / 12).take_while(|i| line(*i)).count() as u32));
    let table = left > 0 && (right > 0 || narrow(&|i| col(w - 1 - i))) || right > 0 && narrow(&col);
    if !table && (left + right == 0 || top + bottom == 0) {
        let bar = |size: u32, n: u32, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| {
            if n == 0 || n + 2 > size / 15 {
                return 0;
            }
            // A wooden table is brown.
            let (red, green, blue) = ys.clone().step_by(3).flat_map(|y| xs.clone().step_by(2).map(move |x| (x, y))).fold((0u64, 0u64, 0u64), |s, (x, y)| {
                let p = img.get_pixel(x, y);
                (s.0 + p[0] as u64, s.1 + p[1] as u64, s.2 + p[2] as u64)
            });
            if blue < green && (red * 4..red * 9).contains(&(green * 10)) {
                return 0;
            }
            let mut v: Vec<u8> = ys.step_by(3).flat_map(|y| xs.clone().step_by(2).map(move |x| (x, y))).map(|(x, y)| g.get_pixel(x, y).0[0]).collect();
            v.sort_unstable();
            if v[(v.len() - 1) * 9 / 10] - v[(v.len() - 1) / 10] <= 16 { n + 2 } else { 0 }
        };
        let (l, r) = (bar(w, left, x0.saturating_sub(left + 2)..x0.saturating_sub(2), 0..h), bar(w, right, x1 + 2..x1 + 2 + right, 0..h));
        let (t, b) = (bar(h, top, 0..w, y0.saturating_sub(top + 2)..y0.saturating_sub(2)), bar(h, bottom, 0..w, y1 + 2..y1 + 2 + bottom));
        (x0, x1, y0, y1) = (x0 - l, x1 + r, y0 - t, y1 + b);
    }
    if x0 == 0 && y0 == 0 && x1 == w && y1 == h {
        return img;
    }
    imageops::crop_imm(&img, x0, y0, x1 - x0, y1 - y0).to_image()
}

/// The colour of a highlighter pen: saturated but bright. Coloured print is darker.
fn is_highlighter(p: &image::Rgb<u8>) -> bool {
    let [r, g, b] = p.0;
    r.max(g).max(b) - r.min(g).min(b) > 60 && (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000 > 140
}

/// Hide the marks of highlighter pens by making them white. Only marks with dark print on
/// them: coloured letters have none, and white letters on a coloured bar would be lost.
fn hide_highlighter(img: &mut RgbImage, dpi: f32) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let side = (dpi / 38.0).max(3.0) as usize;
    let (nx, ny) = (w.div_ceil(side), h.div_ceil(side));
    #[derive(Clone, Copy, Default)]
    struct Block {
        pen: u32,
        dark: u32,
        white: u32,
        mark: bool,
        hide: bool,
    }
    let mut blocks = vec![Block::default(); nx * ny];
    for (x, y, p) in img.enumerate_pixels() {
        let b = &mut blocks[y as usize / side * nx + x as usize / side];
        if is_highlighter(p) {
            b.pen += 1;
        } else if p.0.iter().all(|c| *c > 225) {
            b.white += 1;
        } else if (p.0[0] as u32 * 299 + p.0[1] as u32 * 587 + p.0[2] as u32 * 114) / 1000 < 110 {
            b.dark += 1;
        }
    }
    let area = (side * side) as u32;
    blocks.iter_mut().for_each(|b| b.mark = b.pen * 4 >= area);
    let around = |b: usize| {
        let (x, y) = (b % nx, b / nx);
        (y.saturating_sub(1)..(y + 2).min(ny)).flat_map(move |y| (x.saturating_sub(1)..(x + 2).min(nx)).map(move |x| y * nx + x))
    };
    let mut seen = vec![false; blocks.len()];
    for start in 0..blocks.len() {
        if !blocks[start].mark || seen[start] {
            continue;
        }
        seen[start] = true;
        let mut mark = vec![start];
        let mut next = 0;
        while next < mark.len() {
            for b in around(mark[next]) {
                if blocks[b].mark && !std::mem::replace(&mut seen[b], true) {
                    mark.push(b);
                }
            }
            next += 1;
        }
        let dark: u32 = mark.iter().map(|b| blocks[*b].dark).sum();
        // White inside the mark, not the paper around it.
        let inside: Vec<usize> = mark.iter().copied().filter(|b| around(*b).all(|n| blocks[n].mark)).collect();
        let white: u32 = inside.iter().map(|b| blocks[*b].white).sum();
        if dark * 100 >= 3 * area * mark.len() as u32 && white * 100 < 3 * area * inside.len().max(1) as u32 {
            mark.iter().flat_map(|b| around(*b)).for_each(|b| blocks[b].hide = true);
        }
    }
    for (x, y, p) in img.enumerate_pixels_mut() {
        if blocks[y as usize / side * nx + x as usize / side].hide && is_highlighter(p) {
            p.0 = [255; 3];
        }
    }
}

/// Whether the page is turned by one of the angles in `which`; `apply`: turn it upright.
fn turn_upright(pg: &mut Page, models: &ocr::Models, which: impl Fn(u32) -> bool, apply: bool) -> bool {
    let Some(turn) = models.orientation(&pg.img).filter(|a| which(*a)).map(|a| (360 - a) % 360) else { return false };
    let sure = quality::confirm_rotation(models, &pg.img, turn);
    if sure && apply {
        pg.img = ocr::rotate_quarter(&pg.img, turn);
        pg.notes.push(tr!("turned by {turn}°", "um {turn}° gedreht"));
    }
    sure
}

/// Where to cut a double page: in the gap near the middle that no print crosses. None: this is
/// a single wide page, a cut would go through words. A dark gutter counts as a gap, since it
/// changes slowly from top to bottom while print changes all the time.
fn gutter(img: &RgbImage) -> Option<u32> {
    let (w, h) = img.dimensions();
    let small = if w > 1200 { imageops::thumbnail(img, 1200, (h * 1200 / w).max(1)) } else { img.clone() };
    let small = imageops::grayscale(&small);
    let (sw, sh) = small.dimensions();
    let calm = |x: u32| {
        let print = (2..sh).filter(|y| small.get_pixel(x, *y).0[0].abs_diff(small.get_pixel(x, *y - 2).0[0]) > 40).count();
        print as f32 <= 0.006 * sh as f32
    };
    // The widest gap between 40 and 60 percent of the width.
    let (from, to) = (sw * 2 / 5, sw * 3 / 5);
    let (mut best, mut start) = ((0, 0), from);
    for x in from..=to {
        if x == to || !calm(x) {
            if x - start > best.1 - best.0 {
                best = (start, x);
            }
            start = x + 1;
        }
    }
    let gap = best.1 - best.0;
    if (gap as f32) < 0.02 * sw as f32 {
        return None;
    }
    // As close to the middle as the gap allows, but not at its very edge.
    let rim = (gap / 2).min(sw * 3 / 200);
    let x = (sw / 2).clamp(best.0 + rim, best.1 - rim);
    Some((x as u64 * w as u64 / sw as u64) as u32)
}

/// Prepare a page for recognition and output as the task asks for: one page, two (a double
/// page was cut) or none (blank).
fn prepare(mut page: Page, p: &Processing, models: &ocr::Models, log: &mut Vec<String>) -> Vec<Page> {
    // First turn a page that lies on its side: upright it may not be a double page at all.
    let on_side = p.split_spreads && turn_upright(&mut page, models, |a| a % 180 == 90, p.page != PageImage::Original);
    let (w, h) = page.img.dimensions();
    let wide = p.split_spreads && w as f32 > h as f32 * 1.25 && !(on_side && p.page == PageImage::Original);
    let mut cut = if wide { gutter(&page.img) } else { None };
    if cut.is_some() && p.page == PageImage::Clean {
        // Without the lid of the scanner around it half of the picture is a page of the book.
        let book = crop_page_edges(page.img.clone());
        if let Some(c) = gutter(&book) {
            (page.img, cut) = (book, Some(c));
        }
    }
    let (w, h) = page.img.dimensions();
    if wide && cut.is_none() {
        page.notes.push(tr!("not split, print runs across the middle", "nicht geteilt, in der Mitte steht Druck"));
    }
    let mut pages: Vec<Page> = if let Some(cut) = cut {
        [("a", 0, cut), ("b", cut, w - cut)]
            .map(|(side, x, width)| Page {
                img: imageops::crop_imm(&page.img, x, 0, width, h).to_image(),
                dpi: page.dpi,
                measured: page.measured,
                ink: page.ink,
                sheet: Some((w as f32 / 2. / page.dpi, h as f32 / page.dpi)),
                text: None,
                label: format!("{}{side}", page.label),
                notes: page.notes.clone(),
            })
            .into()
    } else {
        vec![page]
    };
    if p.drop_blank_pages {
        // Completely empty ones only. What else is blank shows after reading.
        pages.retain(|pg| {
            let keep = !layout::is_empty(&pg.img);
            if !keep {
                log.push(blank_note(&pg.label));
            }
            keep
        });
    }
    for pg in &mut pages {
        if p.page == PageImage::Original {
            continue;
        }
        if let Some(lines) = picture(pg, p, models) {
            pg.notes.push(tr!("a picture, left as it is", "ein Bild, unverändert übernommen"));
            // A caption tells which way is up.
            if lines > 1 && pg.sheet.is_none() {
                turn_upright(pg, models, |a| a != 0, true);
            }
            if let Some(s) = pg.sheet {
                let img = std::mem::take(&mut pg.img);
                pg.img = quality::resize_paper(img, &mut pg.dpi, quality::usual_sheet(s).unwrap_or(s));
            }
            continue;
        }
        let paper = straighten(pg, p, models);
        if p.page == PageImage::Clean {
            clean(pg, p);
        }
        if let Some(paper) = paper {
            let img = std::mem::take(&mut pg.img);
            pg.img = if pg.sheet.is_some() {
                quality::resize_paper(img, &mut pg.dpi, quality::usual_sheet(paper).unwrap_or(paper))
            } else {
                quality::fit_paper(img, &mut pg.dpi, paper)
            };
        }
    }
    pages
}

/// Not a page but a portrait, a view or a cover: a lot of it is darker than paper with hardly a
/// line of text, most of it is dark and in colour, its ground changes all over the place, or it
/// is all in bright or perfectly even colours. Straightening and whitening would only spoil it. Gives the number of lines; None for a page.
fn picture(pg: &Page, p: &Processing, models: &ocr::Models) -> Option<usize> {
    let vivid = |img: &RgbImage| quality::colour_share(img, 150) >= 0.5 || quality::drawn(img);
    if quality::dark_share(&pg.img) < 0.2 && !vivid(&pg.img) {
        return None;
    }
    // Without the dark lid around a small sheet.
    let inner = crop_page_edges(pg.img.clone());
    let dark = quality::dark_share(&inner);
    // As good as one in strong colours: a bright room, even with labels on it, and a cover
    // without any paper to be seen. Coloured paper and the light of a lamp stay below 150.
    let cover = quality::colour_share(&inner, 150) >= 0.3 && quality::paper_share(&inner) < 0.15;
    let vivid = vivid(&inner) || cover || quality::patchy(&inner);
    let most = if vivid || dark >= 0.55 && quality::colour_share(&inner, 40) >= 0.25 { 20 } else { 6 };
    let lines = models.text_lines(&inner).filter(|n| (vivid || dark >= 0.2) && *n < most)?;
    // Shade glides over a page. An old photograph is as grey, but its ground is nowhere even; that
    // of a crumpled note is not either, but it has more writing on it.
    if !vivid && dark < 0.55 && quality::shaded(&inner) && !(lines <= 3 && quality::ground(&inner).1) {
        return None;
    }
    // A note on a dark table.
    let note = p.flatten && crate::perspective::rectify(&pg.img).is_some();
    (!note).then_some(lines)
}

fn blank_note(label: &str) -> String {
    tr!("Page {label}: blank, left out.", "Seite {label}: leer, weggelassen.")
}

/// Flatten, turn upright, straighten, raise a low resolution. With `PageImage::Clean` the
/// paper is evened out first, while scanner streaks still run exactly up and down.
/// Gives the size of the sheet in inches, which the page is to keep; None for a picture.
fn straighten(pg: &mut Page, p: &Processing, models: &ocr::Models) -> Option<(f32, f32)> {
    let size = |pg: &Page| (pg.img.width() as f32 / pg.dpi, pg.img.height() as f32 / pg.dpi);
    let scanned = size(pg);
    let sheet = p.flatten.then(|| crate::perspective::rectify(&pg.img)).flatten();
    let cut_out = sheet.is_some();
    if let Some((flat, tilt)) = sheet {
        (pg.img, pg.sheet) = (flat, None);
        if !pg.measured || !quality::from_scanner(scanned, size(pg), tilt) {
            pg.dpi = quality::photo_dpi(pg.img.width(), pg.img.height()).unwrap_or(pg.dpi);
        }
        pg.notes.push(tr!("sheet cut out and perspective corrected", "Blatt ausgeschnitten und Perspektive korrigiert"));
    }
    let scan = !quality::photo(&pg.img);
    if p.page == PageImage::Clean {
        let repair = if scan { cleanup::repair_scan_lines } else { cleanup::remove_scan_lines };
        let n = repair(&mut pg.img, "both", 70);
        if n > 0 {
            pg.notes.push(tr!("scanner streaks removed", "Scannerstreifen entfernt"));
        }
        if !cut_out {
            pg.img = crop_page_edges(std::mem::take(&mut pg.img));
        }
        if scan {
            let even_out = if cut_out { quality::level_photo } else { quality::level };
            even_out(&mut pg.img, pg.dpi);
            if p.dust {
                cleanup::remove_specks(&mut pg.img, dust_size(pg.dpi), pg.dpi);
            }
        }
    }
    // A narrow dark rim belongs to the scanner, behind a wide one the sheet was smaller.
    let mut paper = pg.sheet.unwrap_or(size(pg));
    if pg.sheet.is_none() && !cut_out && paper.0 > scanned.0 * 0.96 && paper.1 > scanned.1 * 0.96 {
        paper = scanned;
    }
    if !scan {
        if p.flatten {
            unwarp(pg, models, false);
        }
        // Coloured paper looks like a photo here. A real one has the size of no usual sheet.
        return (cut_out || pg.sheet.is_some() || quality::usual_sheet(paper).is_some()).then_some(paper);
    }
    let (w, h) = pg.img.dimensions();
    if turn_upright(pg, models, |a| a != 0, true) && w != h && pg.img.dimensions() == (h, w) {
        paper = (paper.1, paper.0);
    }
    if let Some((flat, ..)) = quality::straighten_receipt(&pg.img) {
        pg.img = flat;
        pg.notes.push(tr!("bent sheet straightened", "gebogenes Blatt begradigt"));
    } else {
        let a = quality::skew(&pg.img);
        if a.abs() >= 0.09 {
            pg.img = quality::rotate(&pg.img, a);
            let a = a.abs();
            pg.notes.push(tr!("straightened by {a:.1}°", "um {a:.1}° begradigt"));
        }
        // Only now: next to a slanting page every bent one looks straighter.
        if p.flatten && quality::line_bend(&pg.img, pg.dpi).is_none_or(|b| b > BENT) {
            unwarp(pg, models, true);
        }
    }
    // Snippets are read better as they are.
    let snippet = pg.img.width() > pg.img.height().saturating_mul(2);
    if pg.dpi < 250.0 && !snippet {
        let target = DPI.min(pg.dpi * 2.5);
        pg.img = scaled(&pg.img, target / pg.dpi, imageops::FilterType::CatmullRom);
        pg.dpi = target;
    }
    Some(paper)
}

/// From this bend of the lines (mm) on flattening a scanned page is tried. The model itself
/// leaves waves of 0.1 to 0.3 mm. Flat scans measure up to 0.16, with rare outliers.
const BENT: f32 = 0.3;

fn dust_size(dpi: f32) -> u32 {
    (dpi / 90.).round().clamp(1., 4.) as u32
}

/// Curved lines (book pages) and perspective (photos): the document unwarping model.
/// The model bends straight lines a little, so it must be worth it. `scan`: the page has been
/// straightened already.
fn unwarp(pg: &mut Page, models: &ocr::Models, scan: bool) {
    let (w, h) = pg.img.dimensions();
    let s = (3600.0 / w.max(h) as f32).min(1.0);
    let small = if s < 1.0 { scaled(&pg.img, s, imageops::FilterType::Triangle) } else { pg.img.clone() };
    // A white border keeps the model from cutting off text at the page edge.
    let pad = (small.width().max(small.height()) as f32 * 0.04) as u32;
    let mut input = RgbImage::from_pixel(small.width() + 2 * pad, small.height() + 2 * pad, image::Rgb([255; 3]));
    imageops::overlay(&mut input, &small, pad as i64, pad as i64);
    let Some(mut flat) = models.unwarp(&input) else {
        pg.notes.push(tr!("not flattened, the model uvdoc.onnx is missing", "nicht geglättet, das Modell uvdoc.onnx fehlt"));
        return;
    };
    // Kept only if the lines really run straighter than before and nothing got lost.
    let (old, new) = (layout::ink_ratio(&input), layout::ink_ratio(&flat));
    let complete = new >= old * 0.78 && new <= old * 1.65 && old > 0.0005;
    if !complete {
        return;
    }
    let mut dpi = pg.dpi * flat.width() as f32 / input.width() as f32 * s;
    if scan {
        let a = quality::skew(&flat);
        if a.abs() >= 0.09 {
            flat = quality::rotate(&flat, a);
        }
        // The model takes the margin for something around the sheet and enlarges the print.
        // Compared at 100 dpi, where the noise of a scan is no print.
        let area = |img: &RgbImage, dpi: f32| {
            let [x0, y0, x1, y1] = quality::print_box(&scaled(img, 100. / dpi, imageops::FilterType::Triangle), 100.);
            (x1 - x0) as f32 * (y1 - y0) as f32
        };
        let grown = (area(&flat, dpi) / area(&pg.img, pg.dpi)).sqrt();
        if (1.0..=1.35).contains(&grown) {
            dpi *= grown;
        }
    }
    // Without the white border the page has its old size again.
    flat = quality::resize_paper(flat, &mut dpi, (w as f32 / pg.dpi, h as f32 / pg.dpi));
    if scan {
        let bends = quality::line_bend(&flat, dpi).zip(quality::line_bend(&pg.img, pg.dpi));
        if bends.is_some_and(|(new, old)| new > 0.6 * old) {
            return;
        }
    }
    // Measured on straightened scans: flat ones get worse (0.7 to 0.97 of the straightness),
    // bent ones better (1.1 to 1.6). In between the page stays as it is.
    let gain = if scan { 1.08 } else { 1.03 };
    if ocr::line_straightness(&flat) > ocr::line_straightness(&pg.img) * gain {
        pg.dpi = dpi;
        pg.img = flat;
        pg.notes.push(tr!("curved lines flattened", "gewölbte Zeilen geglättet"));
    }
}

/// White paper without folds, holes and dust, as far as the task wants it.
fn clean(pg: &mut Page, p: &Processing) {
    let scan = !quality::photo(&pg.img);
    let photographs: Vec<_> = quality::photographs(&pg.img, pg.dpi)
        .into_iter()
        .map(|b| b.map(|v| v as u32))
        .map(|b| (b, imageops::crop_imm(&pg.img, b[0], b[1], b[2] - b[0], b[3] - b[1]).to_image()))
        .collect();
    if p.folds {
        let before = pg.img.clone();
        cleanup::remove_fold_marks(&mut pg.img);
        let (n, _) = cleanup::fold_residue_rounds(&before, &mut pg.img, pg.dpi, 5);
        if n > 0 {
            pg.notes.push(tr!("fold lines removed", "Falzlinien entfernt"));
        }
        // A fold is never as even as print.
        let print = quality::pale_print(&before, pg.dpi);
        for ((p, old), _) in pg.img.pixels_mut().zip(before.pixels()).zip(&print).filter(|(_, print)| **print > 0) {
            *p = *old;
        }
    }
    // Measured on noisy, slightly skewed scans: 84 → 97.7 % of the words right.
    let noisy = scan && ocr::noise_level(&pg.img) > 5.0;
    ocr::whiten_background(&mut pg.img, true);
    if noisy {
        pg.img = ocr::median3(&pg.img);
        pg.notes.push(tr!("image noise reduced", "Bildrauschen verringert"));
    }
    if p.dust {
        cleanup::remove_specks(&mut pg.img, 4, pg.dpi);
    }
    // What is left of folds, holes, sheet edges and dust once the paper is white.
    if !quality::photo(&pg.img) {
        let o = residue::Options { folds: p.folds, holes: p.holes, edges: true, specks: p.dust };
        pg.notes.extend(residue::clean(&mut pg.img, pg.dpi, o).text());
    }
    for (b, photograph) in photographs {
        imageops::replace(&mut pg.img, &photograph, b[0] as i64, b[1] as i64);
    }
}

/// The picture the text is read from. A page whose look must not change is cleaned on a
/// copy; the marks of highlighter pens are hidden from the recognition only.
fn reading_copy<'a>(pg: &'a Page, p: &Processing) -> Cow<'a, RgbImage> {
    let mut img = Cow::Borrowed(&pg.img);
    if p.page == PageImage::Clean && ocr::coloured_paper(&pg.img) {
        ocr::whiten_background(img.to_mut(), false);
    }
    if quality::photo(&pg.img) {
        return img;
    }
    if p.page != PageImage::Clean {
        let c = img.to_mut();
        cleanup::repair_scan_lines(c, "both", 50);
        quality::level(c, pg.dpi);
        cleanup::remove_specks(c, dust_size(pg.dpi), pg.dpi);
        if ocr::noise_level(c) > 5.0 {
            ocr::whiten_background(c, false);
            *c = ocr::median3(c);
        }
    }
    if img.pixels().any(is_highlighter) {
        hide_highlighter(img.to_mut(), pg.dpi);
    }
    img
}

/// Process one document. The work runs on a thread of its own.
pub async fn process_document(job: DocJob, cancel: &Arc<AtomicBool>) -> DocResult {
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || process(&job, &cancel)).await.unwrap_or_else(|e| {
        let mut r = DocResult::default();
        r.error(e);
        r
    })
}

fn process(job: &DocJob, cancel: &AtomicBool) -> DocResult {
    let mut res = DocResult::default();
    let (task, files, prog) = (&job.task, &job.files, &*job.progress);
    prog.set(0.01, tr!("Opening the file", "Datei wird geöffnet"));

    // A single PDF made on a computer is not turned into pictures: its text is complete, and
    // the file itself can be saved unless the output asks for something else.
    let mut first_pdf = match &files[..] {
        [f] if f.is_pdf() => Some(PdfFile::open(&f.path, !task.processing.redo_pdf_text)),
        _ => None,
    };
    let own_texts: Option<Vec<String>> = match &first_pdf {
        Some(Ok(pdf)) => pdf.digital().map(|t| t.into_iter().map(str::to_string).collect()),
        _ => None,
    };
    let digital = own_texts.is_some();
    let keep_file = |o: &Output| digital && o.is_pdf() && !o.pdf.grayscale && !o.pdf.archive;
    let from_pages: Vec<bool> = task.outputs.iter().map(|o| o.is_pdf() && !keep_file(o)).collect();

    let mut sheets: Vec<Sheet> = Vec::new();
    let mut pictures = Vec::new();
    if let Some(texts) = own_texts.filter(|_| !from_pages.contains(&true)) {
        res.log.push(tr!(
            "The PDF was made on a computer: its pages and text are taken over as they are.",
            "Das PDF stammt vom Computer: Seiten und Text werden unverändert übernommen."
        ));
        sheets.extend(texts.into_iter().enumerate().map(|(i, t)| Sheet { label: (i + 1).to_string(), text: Some(t), ocr: None }));
    } else {
        let mut reader = match Reader::new(task, &from_pages, cancel, prog, false) {
            Ok(r) => r,
            Err(e) => {
                res.error(e);
                return res;
            }
        };
        let share = 1.0 / files.len().max(1) as f32;
        for (i, f) in files.iter().enumerate() {
            if let Err(e) = reader.file(f, first_pdf.take(), i as f32 * share, share) {
                reader.res.error(format!("{}: {e}", f.path.display()));
            }
            if reader.canceled {
                break;
            }
        }
        res = reader.res;
        if reader.canceled {
            res.errors += 1;
            res.log.push(tr!("Stopped before it was finished, nothing was saved.", "Vor dem Ende angehalten, es wurde nichts gespeichert."));
            return res;
        }
        if res.errors > 0 {
            res.log.push(tr!(
                "Nothing was saved, so that no incomplete document appears.",
                "Es wurde nichts gespeichert, damit kein unvollständiges Dokument entsteht."
            ));
            return res;
        }
        if reader.loaded == 0 {
            res.error(tr!("the document has no pages", "das Dokument hat keine Seiten"));
            return res;
        }
        if reader.sheets.is_empty() {
            // Perhaps a very faint print: a document never disappears completely.
            let mut task = task.clone();
            task.processing.drop_blank_pages = false;
            let again = DocJob {
                task,
                files: files.clone(),
                name: job.name.clone(),
                ext: job.ext.clone(),
                number: job.number,
                rel_dir: job.rel_dir.clone(),
                progress: job.progress.clone(),
            };
            let mut res = process(&again, cancel);
            res.log.insert(0, tr!("All pages look blank, so they are kept.", "Alle Seiten wirken leer, deshalb bleiben sie erhalten."));
            return res;
        }
        (sheets, pictures) = (reader.sheets, reader.pictures);
    }
    res.pages = sheets.len();

    let limit = task.processing.hold_below.min(100) as f32;
    // A page without any words (a drawing, a photo) is no page that was read badly.
    let read = |s: &Sheet| s.ocr.as_ref().filter(|t| t.lines.iter().any(|l| !l.words.is_empty())).map(|t| t.mean_confidence() * 100.0);
    for s in &sheets {
        let Some(certainty) = read(s) else { continue };
        // Rounded down, so that it never shows the limit itself.
        let certainty = (certainty * 10.0).floor() / 10.0;
        res.lowest = Some(res.lowest.map_or(certainty, |l: f32| l.min(certainty)));
        if certainty >= limit {
            continue;
        }
        let page = &s.label;
        let reason = tr!(
            "Page {page} was read with only {certainty:.1} % certainty (limit {limit:.0} %).",
            "Seite {page} wurde nur mit {certainty:.1} % Sicherheit gelesen (Grenze {limit:.0} %)."
        );
        res.warning(tr!("{reason} The document is held back, nothing was saved.", "{reason} Das Dokument wird zurückgehalten, es wurde nichts gespeichert."));
        res.review = Some(reason);
        return res;
    }

    // Headers and footers, footnotes, lists, contents, tables.
    prog.set(0.9, tr!("Looking for tables and headers", "Tabellen und Kopfzeilen werden gesucht"));
    let read: Vec<usize> = (0..sheets.len()).filter(|&i| sheets[i].ocr.is_some()).collect();
    let mut texts: Vec<PageText> = read.iter().filter_map(|&i| sheets[i].ocr.take()).collect();
    layout::analyze(&mut texts);
    layout::analyze_tables(&mut texts);
    for (i, t) in read.into_iter().zip(texts) {
        sheets[i].ocr = Some(t);
    }
    let text = sheets
        .iter()
        .map(|s| match (&s.text, &s.ocr) {
            (Some(t), _) => t.clone(),
            (None, Some(o)) => layout::page_text(o, true),
            (None, None) => String::new(),
        })
        .collect::<Vec<_>>()
        .join("\u{c}");

    // Once saving has started every output is written: stopping halfway would leave a
    // document with some of its files, and its original would still count as done.
    let when = chrono::Local::now();
    let parts = naming::NameParts { name: &job.name, ext: &job.ext, when, number: job.number };
    let count = task.outputs.len().max(1) as f32;
    for (i, o) in task.outputs.iter().enumerate() {
        let format = o.format.label();
        prog.set(0.92 + 0.08 * i as f32 / count, tr!("Saving {format}", "{format} wird gespeichert"));
        let base = Path::new(o.folder.trim());
        if !base.is_dir() {
            res.error(crate::sources::no_folder(base));
            continue;
        }
        let dir = base.join(&job.rel_dir);
        if let Err(e) = outfile::create_folders(&dir) {
            let dir = dir.display();
            res.error(tr!("the folder {dir} cannot be created: {e}", "der Ordner {dir} kann nicht angelegt werden: {e}"));
            continue;
        }
        let name = naming::build_name(&o.name, &parts);
        let encoded = pictures.get_mut(i).and_then(Option::take);
        let saved = outfile::write_unique(&dir, &name, o.format.ext(), |to| match o.format {
            Format::Pdf if keep_file(o) => {
                if o.pdf.password.is_empty() {
                    return outfile::copy_contents(&files[0].path, to);
                }
                let data = std::fs::read(&files[0].path).map_err(|e| e.to_string())?;
                std::fs::write(to, pdfout::encrypt(data, &o.pdf.password)?).map_err(|e| e.to_string())
            }
            Format::Pdf => {
                let pages: Vec<_> = encoded.unwrap_or_else(|| Ok(vec![]))?.into_iter().zip(sheets.iter().map(|s| s.ocr.as_ref())).collect();
                std::fs::write(to, pdfout::pdf(&pages, &o.pdf)?).map_err(|e| e.to_string())?;
                if o.pdf.archive { validate_pdfa(to) } else { Ok(()) }
            }
            Format::Txt => export::write_txt(to, &text, o.line_breaks).map_err(|e| e.to_string()),
            Format::Docx => export::write_docx(to, &text, o.line_breaks).map_err(|e| e.to_string()),
            Format::Html => export::write_html(to, &name, &text, o.line_breaks).map_err(|e| e.to_string()),
        });
        match saved {
            Ok(path) => {
                let file = path.display();
                res.log.push(tr!("Saved: {file}", "Gespeichert: {file}"));
                res.outputs.push(path);
            }
            Err(e) => res.error(e),
        }
    }
    if !res.outputs.is_empty() && !text.chars().any(|c| c.is_alphanumeric()) {
        res.warning(tr!("no text was found in the document", "im Dokument wurde kein Text gefunden"));
    }
    res
}

/// Reads the pages of a document and keeps what the outputs need of them.
struct Reader<'a> {
    p: &'a Processing,
    outputs: &'a [Output],
    models: Arc<ocr::Models>,
    params: ocr::OcrParams,
    dictionary: Option<Arc<dict::Dictionary>>,
    cancel: &'a AtomicBool,
    prog: &'a Progress,
    /// A PDF is written from the pages: it needs the position of every word.
    positions: bool,
    /// Only the first page is read, for the web page.
    preview: bool,
    before: String,
    sample: Option<serde_json::Value>,
    /// Longest side of the page as loaded.
    source_side: u32,
    /// Share of the document loaded so far.
    done: f32,
    loaded: usize,
    sheets: Vec<Sheet>,
    /// Per output that writes a PDF from the pages: the pictures encoded so far.
    pictures: Vec<Option<Result<Vec<pdfout::EncodedPage>, String>>>,
    canceled: bool,
    res: DocResult,
}

impl<'a> Reader<'a> {
    fn new(task: &'a Task, from_pages: &[bool], cancel: &'a AtomicBool, prog: &'a Progress, preview: bool) -> Result<Reader<'a>, String> {
        let p = &task.processing;
        let accurate = p.accuracy == Accuracy::Accurate;
        Ok(Reader {
            p,
            outputs: &task.outputs,
            models: ocr::models()?,
            params: ocr::OcrParams {
                quality: accurate,
                collect_evidence: accurate,
                thorough: accurate,
                lang_letters: ocr::language_letters(&p.languages),
                ..Default::default()
            },
            dictionary: dict::for_languages(&p.languages),
            cancel,
            prog,
            positions: from_pages.contains(&true),
            preview,
            before: String::new(),
            sample: None,
            source_side: 0,
            done: 0.0,
            loaded: 0,
            sheets: Vec::new(),
            pictures: from_pages.iter().map(|b| b.then(|| Ok(Vec::new()))).collect(),
            canceled: false,
            res: DocResult::default(),
        })
    }

    /// Read a file, which stands for the part `from .. from + share` of the document.
    fn file(&mut self, f: &InputFile, opened: Option<Result<PdfFile, String>>, from: f32, share: f32) -> Result<(), String> {
        self.done = from;
        if f.is_pdf() {
            let pdf = opened.unwrap_or_else(|| PdfFile::open(&f.path, !self.p.redo_pdf_text))?;
            let n = pdf.len() as f32;
            pdf.each_page(DPI, |i, img, dpi| {
                self.done = from + share * i as f32 / n;
                let ink = pdf.ink(i) && img.pixels().all(|p| p.0[0].abs_diff(p.0[1]) < 4 && p.0[1].abs_diff(p.0[2]) < 4);
                self.page(img, dpi, true, ink, pdf.text(i).map(str::to_string))
            })?;
            return Ok(());
        }
        each_picture(&f.path, |mut img, mut dpi, measured| {
            let ink = img.pixels().all(|p| matches!(p.0, [0, 0, 0] | [255, 255, 255]));
            if dpi > DPI * 1.15 {
                img = scaled(&img, DPI / dpi, imageops::FilterType::Triangle);
                dpi = DPI;
            }
            self.page(img, dpi, measured, ink, None)
        })
    }

    fn stage(&self, text: String) {
        self.prog.set(0.02 + 0.86 * self.done, text);
    }

    /// A page as loaded. False: no more pages, please.
    fn page(&mut self, img: RgbImage, dpi: f32, measured: bool, ink: bool, text: Option<String>) -> bool {
        if self.stopped() {
            return false;
        }
        self.loaded += 1;
        self.source_side = img.width().max(img.height());
        if self.preview {
            self.before = thumbnail(&img);
        }
        let page = Page { img, dpi, measured, ink, sheet: None, text, label: self.loaded.to_string(), notes: vec![] };
        let pages = if page.text.is_some() {
            vec![page]
        } else {
            let n = &page.label;
            self.stage(tr!("Page {n}: preparing", "Seite {n}: wird vorbereitet"));
            prepare(page, self.p, &self.models, &mut self.res.log)
        };
        pages.into_iter().all(|pg| self.prepared(pg))
    }

    fn stopped(&mut self) -> bool {
        self.canceled |= self.cancel.load(Ordering::Relaxed);
        self.canceled
    }

    /// A page after the clean-up. False: no more pages, please.
    fn prepared(&mut self, mut pg: Page) -> bool {
        if self.stopped() {
            return false;
        }
        let mut found = None;
        if pg.text.is_none() || self.positions {
            let limit = self.preview.then(|| std::time::Duration::from_secs(30));
            let free = load::wait_for_memory(self.cancel, limit, || {
                self.stage(tr!("Waiting for free memory", "Wartet auf freien Arbeitsspeicher"));
            });
            if !free {
                if self.preview {
                    self.res.error(tr!("not enough free memory, please close other programs", "zu wenig freier Arbeitsspeicher, bitte andere Programme schließen"));
                }
                self.canceled = true;
                return false;
            }
            let n = pg.label.clone();
            self.stage(tr!("Page {n}: reading the text", "Seite {n}: Text wird erkannt"));
            match self.recognize(&pg) {
                Ok((t, notes)) => {
                    pg.notes.extend(notes);
                    found = Some(t);
                }
                Err(e) => self.res.error(tr!("page {n}: {e}", "Seite {n}: {e}")),
            }
        }
        // Pages without text that hold next to nothing: a little dirt, a punch hole.
        if let (true, None, Some(t)) = (self.p.drop_blank_pages, &pg.text, &found) {
            if t.lines.iter().all(|l| l.words.is_empty()) && layout::is_blank(&pg.img) {
                self.res.log.push(blank_note(&pg.label));
                return true;
            }
        }
        if self.preview {
            self.sample = Some(self.preview_data(&pg, found));
            return false;
        }
        self.log_page(&pg, found.as_ref());
        self.keep(pg, found);
        true
    }

    fn log_page(&mut self, pg: &Page, found: Option<&PageText>) {
        let n = &pg.label;
        let mut line = match (found, &pg.text) {
            (Some(t), _) => {
                let words = t.lines.iter().map(|l| l.words.len()).sum::<usize>();
                let certainty = (t.mean_confidence() * 100.0).floor();
                if words == 0 {
                    tr!("Page {n}: no text found", "Seite {n}: kein Text gefunden")
                } else {
                    tr!("Page {n}: {words} words, {certainty:.0} % certain", "Seite {n}: {words} Wörter, {certainty:.0} % sicher")
                }
            }
            (None, Some(_)) => tr!("Page {n}: has its own text, which is used", "Seite {n}: hat eigenen Text, der übernommen wird"),
            (None, None) => return,
        };
        for note in &pg.notes {
            line += "; ";
            line += note;
        }
        self.res.log.push(line + ".");
    }

    /// The text of a page, and notes for the log.
    fn recognize(&mut self, pg: &Page) -> Result<(PageText, Vec<String>), String> {
        let m = self.models.clone();
        let accurate = self.p.accuracy == Accuracy::Accurate;
        let dictionary = self.dictionary.clone();
        let mut notes = Vec::new();
        let reading = reading_copy(pg, self.p);
        let reading = reading.as_ref();
        // Raising the resolution helps to read small letters, but can split large ones into
        // extra boxes: text is looked for at the original size.
        let mut first = self.params.clone();
        if accurate && self.source_side < reading.width().max(reading.height()) {
            first.max_side = self.source_side.clamp(960, 2400);
        }
        let mut t = m.recognize_page(reading, &first)?;
        if accurate {
            notes.extend(self.second_look(&m, reading, &first, &mut t));
            quality::recover_margin(&m, reading, &first, &mut t);
            quality::resolve_print(&mut t, dictionary.as_deref(), reading);
        }
        layout::detect_bold(&pg.img, &mut t);
        // Sure readings and numbers stay as printed, whatever the dictionary says.
        let sure: Vec<Option<String>> = t
            .lines
            .iter()
            .flat_map(|l| &l.words)
            .map(|w| (w.conf > 0.94 || w.text.chars().any(|c| c.is_ascii_digit())).then(|| w.text.clone()))
            .collect();
        dict::auto_case(&mut t, dictionary.as_deref());
        if let Some(d) = &dictionary {
            dict::correct_page(&mut t, d);
        }
        for (word, text) in t.lines.iter_mut().flat_map(|l| &mut l.words).zip(sure) {
            if let Some(text) = text {
                word.text = text;
            }
        }
        if accurate {
            quality::join_amounts(&mut t);
            if let Some(d) = &dictionary {
                quality::split_print(&mut t, reading, d);
                dict::restore_print(&mut t, d);
            }
        }
        quality::capital_i(&mut t);
        quality::correct(&mut t, &self.p.corrections);
        if accurate {
            quality::flag_amount_columns(&mut t);
        }
        quality::round_zeros(&mut t);
        quality::space_after_section_sign(&mut t, reading);
        let mut left_out = quality::drop_noise(&mut t, |w| {
            let long = w.chars().count() >= 4 && dictionary.as_ref().is_some_and(|d| d.contains(w));
            long || (!w.is_empty() && self.p.corrections.lines().any(|r| r.split_once('=').is_some_and(|(_, v)| v.trim_start_matches('>').trim() == w)))
        });
        // Only now: a page that is mostly hard to read must still look like one above.
        left_out += quality::drop_unseen(&mut t, &pg.img);
        self.res.words += left_out;
        self.res.uncertain_words += left_out;
        if left_out > 0 {
            notes.push(tr!("{left_out} unreadable marks left out of the text", "{left_out} unlesbare Zeichen nicht in den Text übernommen"));
        }
        if self.p.barcodes {
            let codes = layout::find_barcodes(&pg.img);
            notes.extend(codes.iter().filter(|c| c.printable).map(|c| format!("{}: {}", c.format, c.text)));
            layout::apply_barcodes(&mut t, &codes);
        }
        for w in t.lines.iter().flat_map(|l| &l.words) {
            self.res.words += 1;
            self.res.uncertain_words += (w.conf < 0.8 || w.check_number) as usize;
        }
        if accurate {
            quality::align_words(&pg.img, &mut t);
            quality::reading_order(&mut t);
        }
        Ok((t, notes))
    }

    /// Read uncertain pages, or only their uncertain lines, again with more contrast and
    /// keep the better reading of every word.
    fn second_look(&self, m: &ocr::Models, reading: &RgbImage, first: &ocr::OcrParams, t: &mut PageText) -> Option<String> {
        let weak = t.lines.iter().flat_map(|l| &l.words).filter(|w| w.conf < 0.78).count();
        let mostly_fine = t.mean_confidence() >= 0.95;
        let bands = if mostly_fine { uncertain_bands(t) } else { vec![] };
        if (mostly_fine && bands.is_empty()) || (t.mean_confidence() * 100.0 >= RETRY_BELOW && weak < 2) || self.cancel.load(Ordering::Relaxed) {
            return None;
        }
        self.stage(tr!("Uncertain words are read again", "Unsichere Stellen werden noch einmal gelesen"));
        let again = ocr::OcrParams { thorough: false, det_threshold: first.det_threshold * 0.8, max_side: self.params.max_side, bands, ..first.clone() };
        let mut contrast = imageops::contrast(reading, 15.0);
        ocr::whiten_background(&mut contrast, false);
        let mut other = m.recognize_page(&contrast, &again).ok()?;
        // Part of a page never replaces the whole one.
        if !mostly_fine && prefer_retry(t, &other) {
            std::mem::swap(t, &mut other);
        }
        let n = quality::fuse(t, &other);
        (n > 0).then(|| tr!("{n} words improved by reading them again", "{n} Wörter durch erneutes Lesen verbessert"))
    }

    /// Encode the page for every PDF that is written from the pages, then drop its picture.
    fn keep(&mut self, pg: Page, ocr: Option<PageText>) {
        for (pages, o) in self.pictures.iter_mut().zip(self.outputs) {
            let Some(Ok(list)) = pages else { continue };
            match pdfout::encode_page(&pg.img, pg.dpi, pg.ink, &o.pdf) {
                Ok(e) => list.push(e),
                Err(e) => *pages = Some(Err(e)),
            }
        }
        self.sheets.push(Sheet { label: pg.label, text: pg.text, ocr });
    }

    fn preview_data(&self, pg: &Page, mut found: Option<PageText>) -> serde_json::Value {
        let (w, h) = (pg.img.width() as f32, pg.img.height() as f32);
        let mut tables = Vec::new();
        if let Some(t) = &mut found {
            layout::detect_tables(t);
            tables = t.tables.iter().map(|t| t.rows.clone()).collect();
        }
        let boxes: Vec<_> = found
            .iter()
            .flat_map(|t| &t.lines)
            .flat_map(|l| &l.words)
            .map(|v| serde_json::json!([v.x0 / w, v.y0 / h, (v.x1 - v.x0) / w, (v.y1 - v.y0) / h, v.conf, v.text, v.check_number]))
            .collect();
        let pdf = self.outputs.iter().find(|o| o.is_pdf());
        let bytes = pdf.filter(|_| pg.text.is_none()).and_then(|o| {
            let encoded = pdfout::encode_page(&pg.img, pg.dpi, pg.ink, &o.pdf).ok()?;
            pdfout::pdf(&[(encoded, found.as_ref())], &PdfOptions { password: String::new(), ..o.pdf.clone() }).ok().map(|b| b.len())
        });
        let after = if pdf.is_some_and(|o| o.pdf.grayscale) {
            thumbnail(&DynamicImage::ImageLuma8(imageops::grayscale(&pg.img)).to_rgb8())
        } else {
            thumbnail(&pg.img)
        };
        serde_json::json!({
            "before": self.before,
            "after": after,
            "boxes": boxes,
            "bytes": bytes,
            "text": pg.text.clone().or(found.as_ref().map(|t| t.plain_text())),
            "certainty": found.as_ref().map(|t| t.mean_confidence()),
            "digital": pg.text.is_some(),
            "notes": pg.notes,
            "tables": tables,
        })
    }
}

/// Heights of the lines with a word that a second reading may still replace (see
/// `quality::fuse`). It rarely changes anything about surer words.
fn uncertain_bands(p: &PageText) -> Vec<(f32, f32)> {
    p.lines.iter().filter(|l| l.words.iter().any(|w| w.conf < 0.92)).map(|l| (l.y0, l.y1)).collect()
}

fn prefer_retry(first: &PageText, second: &PageText) -> bool {
    let count = |p: &PageText| p.lines.iter().map(|l| l.words.len()).sum::<usize>();
    let (a, b) = (count(first), count(second));
    b > 0 && b * 10 >= a * 9 && second.mean_confidence() > first.mean_confidence() + 0.005 && second.mean_confidence() >= 0.60
}

fn thumbnail(img: &RgbImage) -> String {
    use base64::Engine;
    let s = (1400. / img.width() as f32).min(1800. / img.height() as f32).min(1.);
    let thumb = imageops::thumbnail(img, ((img.width() as f32 * s) as u32).max(1), ((img.height() as f32 * s) as u32).max(1));
    let mut buf = vec![];
    let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 86).encode_image(&thumb);
    base64::engine::general_purpose::STANDARD.encode(buf)
}

/// The first page of a file as the task would treat it. Nothing is saved.
pub fn sample(task: &Task, path: &Path) -> Result<serde_json::Value, String> {
    let start = std::time::Instant::now();
    let file = InputFile { path: path.into(), ext: crate::sources::ext_of(path), rel_dir: PathBuf::new(), stem: String::new(), key: String::new() };
    let (cancel, prog) = (AtomicBool::new(false), Progress::default());
    let from_pages = vec![false; task.outputs.len()];
    let mut reader = Reader::new(task, &from_pages, &cancel, &prog, true)?;
    reader.file(&file, None, 0.0, 1.0)?;
    let Reader { sample, res, .. } = reader;
    let mut value = sample.ok_or_else(|| {
        if res.log.is_empty() { tr!("The file has no pages.", "Die Datei hat keine Seiten.") } else { res.log.join(" ") }
    })?;
    value["ms"] = serde_json::json!(start.elapsed().as_millis() as u64);
    Ok(value)
}

/// Check a PDF/A file with veraPDF, if the environment variable HF_VERAPDF names it.
fn validate_pdfa(path: &Path) -> Result<(), String> {
    let Some(exe) = std::env::var_os("HF_VERAPDF") else { return Ok(()) };
    let mut cmd = if Path::new(&exe).extension().is_some_and(|s| s == "jar") {
        let mut c = std::process::Command::new("java");
        c.arg("-jar").arg(exe);
        c
    } else {
        std::process::Command::new(exe)
    };
    let out = cmd
        .args(["--nonpdfext", "--format", "text", "--flavour", "2b"])
        .arg(path)
        .output()
        .map_err(|e| format!("veraPDF: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    if out.status.success() && text.split_whitespace().next() == Some("PASS") {
        return Ok(());
    }
    let text: String = text.chars().take(200).collect();
    Err(tr!("veraPDF does not confirm PDF/A-2b: {text}", "veraPDF bestätigt PDF/A-2b nicht: {text}"))
}

/// Languages the recognition model covers (three-letter codes).
pub const LANGUAGES: &[&str] = &[
    "deu", "eng", "fra", "ita", "spa", "nld", "por", "pol", "ces", "slk", "hun", "ron", "hrv", "slv", "dan", "swe", "nor", "fin", "est", "lav", "lit", "tur", "lat", "isl", "gle", "cym", "afr", "ind", "msa",
];

pub fn is_language(code: &str) -> bool {
    LANGUAGES.contains(&code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(count: usize, conf: f32) -> PageText {
        let words = vec![ocr::Word { conf, ..Default::default() }; count];
        PageText { lines: vec![ocr::Line { words, ..Default::default() }], ..Default::default() }
    }

    #[test]
    fn second_look_only_at_uncertain_lines() {
        let mut p = page(3, 0.99);
        p.lines[0].y1 = 20.;
        let mut weak = p.lines[0].clone();
        (weak.y0, weak.y1) = (40., 60.);
        weak.words[1].conf = 0.7;
        p.lines.push(weak);
        assert_eq!(uncertain_bands(&p), [(40., 60.)]);
    }

    #[test]
    fn confidence_gain_must_preserve_coverage() {
        assert!(!prefer_retry(&page(20, 0.7), &page(4, 0.99)));
        assert!(prefer_retry(&page(20, 0.7), &page(20, 0.82)));
        assert!(!prefer_retry(&page(20, 0.75), &page(20, 0.751)));
        assert!(!prefer_retry(&page(0, 0.), &page(1, 0.4)));
    }

    #[test]
    fn double_pages_are_cut_in_a_gap_only() {
        // Lines of "letters", 5 px wide with 5 px between them.
        let print = |img: &mut RgbImage, from: u32, to: u32| {
            for (line, x) in (0..15u32).flat_map(|line| (from..to).map(move |x| (line, x))) {
                if (x + line * 3) % 10 < 5 {
                    (0..10).for_each(|y| img.put_pixel(x, 40 + line * 35 + y, image::Rgb([20; 3])));
                }
            }
        };
        let white = || RgbImage::from_pixel(1000, 600, image::Rgb([255; 3]));
        let mut single = white();
        print(&mut single, 60, 940);
        assert_eq!(gutter(&single), None, "print across the middle");
        let mut book = white();
        print(&mut book, 60, 480);
        print(&mut book, 560, 940);
        for (x, y) in (500..540).flat_map(|x| (0..600).map(move |y| (x, y))) {
            book.put_pixel(x, y, image::Rgb([90; 3]));
        }
        let cut = gutter(&book).unwrap();
        assert!((485..555).contains(&cut), "{cut}");
        let mut left_only = white();
        print(&mut left_only, 60, 460);
        assert_eq!(gutter(&left_only), Some(500));
    }

    #[test]
    fn highlighter_is_hidden_but_coloured_print_is_read() {
        for pen in [[255, 240, 60], [120, 250, 130], [255, 170, 200], [120, 220, 255]] {
            assert!(is_highlighter(&image::Rgb(pen)), "{pen:?}");
        }
        for print in [[200, 30, 30], [0, 102, 204], [0, 120, 60], [20, 20, 20], [250, 250, 245]] {
            assert!(!is_highlighter(&image::Rgb(print)), "{print:?}");
        }
    }

    #[test]
    fn marks_with_dark_print_are_hidden() {
        let paint = |img: &mut RgbImage, (x0, y0, x1, y1): (u32, u32, u32, u32), c: [u8; 3]| {
            (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).for_each(|(x, y)| img.put_pixel(x, y, image::Rgb(c)));
        };
        // "Letters": strokes 5 px wide every 20 px.
        let letters = |img: &mut RgbImage, y: u32, c: [u8; 3]| (110..590).step_by(20).for_each(|x| paint(img, (x, y, x + 5, y + 30), c));
        let mut page = RgbImage::from_pixel(700, 500, image::Rgb([255; 3]));
        paint(&mut page, (90, 40, 610, 90), [255, 240, 60]);
        letters(&mut page, 50, [20; 3]);
        paint(&mut page, (90, 140, 610, 190), [255, 140, 0]);
        letters(&mut page, 150, [255; 3]);
        letters(&mut page, 250, [255, 140, 0]);
        let before = page.clone();
        hide_highlighter(&mut page, 300.0);
        assert_eq!((page.get_pixel(100, 45).0, page.get_pixel(112, 60).0), ([255; 3], [20; 3]), "a yellow mark over print");
        assert!((120..500).all(|y| (0..700).all(|x| page.get_pixel(x, y) == before.get_pixel(x, y))), "orange bar and print");
    }

    fn scan(img: RgbImage, dpi: f32) -> Page {
        Page { img, dpi, measured: true, ink: false, sheet: None, text: None, label: "1".into(), notes: vec![] }
    }

    #[test]
    fn pictures_are_no_paper() {
        let models = ocr::models().unwrap();
        // A round, shaded "head" and dark "clothes" in front of a light wall.
        let portrait = RgbImage::from_fn(800, 1000, |x, y| {
            let (dx, dy) = (x as f32 - 400., y as f32 - 350.);
            let r = (dx * dx + dy * dy).sqrt();
            image::Rgb(if r < 220. { [200 - (r / 4.) as u8, 150 - (r / 4.) as u8, 120] } else if y > 560 + x.abs_diff(400) / 4 { [30, 40, 70 + (x / 16) as u8] } else { [245; 3] })
        });
        let p = Processing { flatten: true, page: PageImage::Clean, ..Default::default() };
        let page = prepare(scan(portrait.clone(), 150.), &p, &models, &mut vec![]).remove(0);
        assert!(page.img == portrait, "{:?}", page.notes);
        let cover = RgbImage::from_fn(600, 800, |x, y| image::Rgb(if x < 150 && y > 500 { [0; 3] } else { [213, 255, 0] }));
        let page = prepare(scan(cover.clone(), 150.), &p, &models, &mut vec![]).remove(0);
        assert!(page.img == cover, "{:?}", page.notes);
        // The front page of a manual, grey getting lighter towards the bottom.
        let manual = RgbImage::from_fn(600, 800, |x, y| image::Rgb([if y > 760 && x % 20 < 9 { 40 } else { (180 + y / 13) as u8 }; 3]));
        let page = prepare(scan(manual.clone(), 150.), &p, &models, &mut vec![]).remove(0);
        assert!(page.img == manual, "{:?}", page.notes);
        // An old photograph in dull greys: a house front with its windows.
        let front = RgbImage::from_fn(1000, 1200, |x, y| {
            let tone = [96, 150, 118, 182, 104, 165, 88, 140, 196, 110, 172][((x / 70) * 3 + (y / 85) * 5) as usize % 11];
            image::Rgb([tone + (x / 9 + y / 11) as u8 % 9 + (x * 7919 + y * 104_729) as u8 % 5; 3])
        });
        let page = prepare(scan(front.clone(), 150.), &p, &models, &mut vec![]).remove(0);
        assert!(page.img == front, "{:?}", page.notes);
        let print = quality::tests::printed_page(|_| 0.);
        // A cover in red and black with some white print.
        let cover = RgbImage::from_fn(print.width(), print.height(), |x, y| {
            let white = y < 190 && print.get_pixel(x, y)[0] < 128;
            image::Rgb(if white { [255; 3] } else if (x / 300 + y / 400) % 2 == 0 { [12; 3] } else { [215, 10, 12] })
        });
        let lines = models.text_lines(&cover);
        assert!(lines.is_some_and(|n| (6..20).contains(&n)), "{lines:?}");
        assert!(picture(&scan(cover, 150.), &p, &models).is_some());
        // A dark photo of a printed page is one to clean.
        let dark = RgbImage::from_fn(print.width(), print.height(), |x, y| image::Rgb(print.get_pixel(x, y).0.map(|v| (v as u32 * (300 + y) / 2200) as u8)));
        assert!(picture(&scan(dark.clone(), 150.), &p, &models).is_none());
        // Nor is it in the warm light of a lamp, or a short note on the dark lid of a scanner.
        let warm = RgbImage::from_fn(dark.width(), dark.height(), |x, y| {
            let v = dark.get_pixel(x, y)[0] as u32;
            image::Rgb([v as u8, (v * 215 / 255) as u8, (v * 170 / 255) as u8])
        });
        assert!(picture(&scan(warm, 150.), &p, &models).is_none());
        // A bright lamp that is nearly orange, and a yellow sheet on the dark lid.
        let light = |x: u32, y: u32| 255. - 150. * ((x + y) as f32 / 2994.);
        let lamp = RgbImage::from_fn(1240, 1754, |x, y| {
            let v = print.get_pixel(x, y)[0] as f32 / 255. * light(x, y);
            image::Rgb([v as u8, (v * 0.78) as u8, (v * 0.5) as u8])
        });
        assert!(picture(&scan(lamp, 150.), &p, &models).is_none(), "lamp");
        let sheet = scaled(&print, 0.7058, imageops::FilterType::Triangle);
        let mut yellow = RgbImage::from_pixel(1240, 1754, image::Rgb([20; 3]));
        for (x, y, v) in sheet.enumerate_pixels() {
            yellow.put_pixel(x + 180, y + 250, image::Rgb([255, 226, 120].map(|c| (c as u32 * v[0] as u32 / 255) as u8)));
        }
        assert!(picture(&scan(yellow, 150.), &Processing::default(), &models).is_none(), "yellow sheet");
        let hand = RgbImage::from_fn(1240, 1754, |x, y| image::Rgb([if y > 300 && y < 420 && y % 60 < 20 && x % 20 < 12 { 30 } else { (if x + y / 3 < 700 { 140 } else { 215 }) + (x * 7919 + y * 104_729) as u8 % 5 }; 3]));
        assert!(quality::dark_share(&hand) > 0.2);
        assert!(picture(&scan(hand, 150.), &p, &models).is_none(), "a shadow over a short note");
        let mut note = RgbImage::from_pixel(1240, 1754, image::Rgb([20; 3]));
        imageops::replace(&mut note, &RgbImage::from_pixel(1040, 1476, image::Rgb([245; 3])), 0, 0);
        assert!(picture(&scan(note, 150.), &Processing::default(), &models).is_none());
    }

    /// The sheet keeps its size wherever the picture tells it.
    #[test]
    fn pages_come_out_as_large_as_the_sheet() {
        let models = ocr::models().unwrap();
        let mm = |p: &Page| [p.img.width(), p.img.height()].map(|v| (v as f32 / p.dpi * 25.4).round());
        let print = quality::tests::printed_page(|_| 0.);
        let p = Processing { flatten: true, page: PageImage::Clean, ..Default::default() };
        // A5 on a scanner with a dark lid; the same as a photo, whose size nobody knows.
        let mut dark = RgbImage::from_pixel(1240, 1754, image::Rgb([40; 3]));
        imageops::replace(&mut dark, &scaled(&print, 0.7058, imageops::FilterType::Triangle), 180, 250);
        for (measured, size) in [(true, [148., 210.]), (false, [210., 297.])] {
            let page = Page { measured, ..scan(dark.clone(), 150.) };
            let page = prepare(page, &p, &models, &mut vec![]).remove(0);
            assert!(page.notes.iter().any(|n| n.starts_with("sheet cut out")), "{:?}", page.notes);
            assert_eq!(mm(&page), size);
        }
        // Yellow paper with the dark rim of the scanner.
        let yellow = RgbImage::from_fn(1240, 1754, |x, y| {
            let ink = print.get_pixel(x, y)[0] < 128;
            image::Rgb(if x < 29 || y >= 1725 { [20; 3] } else if ink { [30; 3] } else { [250, 235, 140] })
        });
        let page = prepare(scan(yellow, 150.), &Processing::default(), &models, &mut vec![]).remove(0);
        assert_eq!(mm(&page), [210., 297.]);
        // An open book in the corner of the glass: both pages are alike, under a light lid and
        // under a dark one, where the size of the book shows.
        for (lid, size) in [(250, [148., 210.]), (25, [140., 200.])] {
            let book = RgbImage::from_fn(1754, 1240, |x, y| {
                let row = (80..1050).contains(&y) && print.get_pixel(x % 1000 + 120, y + 50)[0] < 128;
                let ink = row && ((60..620).contains(&x) || (890..1450).contains(&x));
                image::Rgb([if x >= 1654 || y >= 1181 { lid } else if ink { 30 } else { 250 }; 3])
            });
            let pages = prepare(scan(book, 150.), &Processing { split_spreads: true, ..Default::default() }, &models, &mut vec![]);
            assert_eq!(pages.iter().map(mm).collect::<Vec<_>>(), [size; 2], "lid {lid}");
        }
    }

    /// Lines of a flat scan that lies a little askew are straightened, never bent by the model
    /// for photos, and the page stays A4.
    #[test]
    fn flat_scans_are_not_flattened() {
        let models = ocr::models().unwrap();
        let p = Processing { flatten: true, page: PageImage::Clean, ..Default::default() };
        for angle in [1.0, -0.6] {
            let img = ocr::rotate_small(&quality::tests::printed_page(|_| 0.), angle);
            let page = prepare(scan(img, 150.), &p, &models, &mut vec![]).remove(0);
            assert!(page.notes.iter().any(|n| n.starts_with("straightened by")), "{:?}", page.notes);
            assert!(!page.notes.iter().any(|n| n.contains("flattened")), "{:?}", page.notes);
            assert!(quality::line_bend(&page.img, page.dpi).unwrap() < 0.15 && quality::skew(&page.img).abs() < 0.15);
            assert_eq!(page.img.dimensions(), (2480, 3508));
        }
    }

    #[test]
    fn only_scanner_borders_are_cropped() {
        let page = |c: u8| RgbImage::from_pixel(600, 800, image::Rgb([c; 3]));
        assert_eq!(crop_page_edges(page(30)).dimensions(), (600, 800), "a dark page");
        let mut scan = page(25);
        imageops::overlay(&mut scan, &RgbImage::from_pixel(540, 760, image::Rgb([240; 3])), 20, 0);
        assert_eq!(crop_page_edges(scan).dimensions(), (540, 760));
        let mut heading = page(240);
        imageops::overlay(&mut heading, &RgbImage::from_pixel(600, 120, image::Rgb([20; 3])), 0, 0);
        for (x, y) in (100..500).step_by(12).flat_map(|x| (50..70).map(move |y| (x, y))) {
            (0..4).for_each(|k| heading.put_pixel(x + k, y, image::Rgb([255; 3])));
        }
        assert_eq!(crop_page_edges(heading).dimensions(), (600, 800), "white letters on a dark bar");
        let mut letterhead = page(255);
        imageops::overlay(&mut letterhead, &RgbImage::from_pixel(600, 14, image::Rgb([20, 72, 44])), 0, 0);
        assert_eq!(crop_page_edges(letterhead.clone()).dimensions(), (600, 800), "a green bar");
        let mut slate = page(255);
        imageops::overlay(&mut slate, &RgbImage::from_pixel(600, 14, image::Rgb([31, 41, 55])), 0, 786);
        assert_eq!(crop_page_edges(slate).dimensions(), (600, 800), "a slate bar");
        let mut scan = page(15);
        imageops::overlay(&mut scan, &letterhead, 0, 10);
        assert_eq!(crop_page_edges(scan).dimensions(), (600, 790), "a green bar below the lid");
        let mut table = RgbImage::from_pixel(600, 800, image::Rgb([20, 30, 90]));
        imageops::overlay(&mut table, &RgbImage::from_pixel(560, 760, image::Rgb([240; 3])), 20, 20);
        assert_eq!(crop_page_edges(table.clone()).dimensions(), (560, 760), "a blue table");
        let mut table = RgbImage::from_pixel(600, 800, image::Rgb([20, 30, 90]));
        imageops::overlay(&mut table, &RgbImage::from_pixel(520, 780, image::Rgb([240; 3])), 80, 20);
        assert_eq!(crop_page_edges(table).dimensions(), (520, 780), "more of it at the left than above");
        let mut table = RgbImage::from_pixel(600, 800, image::Rgb([88, 58, 38]));
        imageops::overlay(&mut table, &RgbImage::from_pixel(560, 800, image::Rgb([240; 3])), 20, 0);
        assert_eq!(crop_page_edges(table).dimensions(), (560, 800), "a table at both sides");
        let mut wood = RgbImage::from_fn(600, 800, |x, _| image::Rgb([60 + (x / 7 % 5 * 9) as u8, 32 + (x / 7 % 5 * 9) as u8, 8 + (x / 7 % 5 * 9) as u8]));
        imageops::overlay(&mut wood, &RgbImage::from_pixel(600, 760, image::Rgb([240; 3])), 0, 0);
        assert_eq!(crop_page_edges(wood).dimensions(), (600, 760), "a wooden table below");
        let along = |v: u32| [60, 38, 22].map(|c| (c + v / 3 % 4 * 3) as u8);
        let mut wood = RgbImage::from_fn(600, 800, |_, y| image::Rgb(along(y)));
        imageops::overlay(&mut wood, &RgbImage::from_pixel(600, 770, image::Rgb([240; 3])), 0, 0);
        assert_eq!(crop_page_edges(wood).dimensions(), (600, 770), "a wooden table with its grain along the sheet");
        let mut wood = RgbImage::from_fn(600, 800, |x, _| image::Rgb(if x < 300 { [88, 58, 38] } else { [128, 90, 60] }));
        imageops::overlay(&mut wood, &RgbImage::from_pixel(560, 800, image::Rgb([240; 3])), 18, 0);
        assert_eq!(crop_page_edges(wood).width(), 582, "a table that is brighter at the right");
    }

    #[test]
    fn resolution_and_transparency_of_pictures() {
        assert_eq!(picture_dpi(3508, 4961, Some(300.0)), (300.0, true), "A3");
        assert!((picture_dpi(2480, 3508, Some(72.0)).0 - 300.0).abs() < 1.0);
        assert!((picture_dpi(8000, 6000, Some(300.0)).0 - 725.5).abs() < 1.0, "a photo is no poster");
        let exif = |little: bool| {
            let int = |v: u32, n: usize| if little { v.to_le_bytes()[..n].to_vec() } else { v.to_be_bytes()[4 - n..].to_vec() };
            let mut d = if little { b"II".to_vec() } else { b"MM".to_vec() };
            for (v, n) in [(42, 2), (8, 4), (2, 2), (0x11a, 2), (5, 2), (1, 4), (38, 4), (0x128, 2), (3, 2), (1, 4), (3, 2), (0, 2), (0, 4), (118, 4), (1, 4)] {
                d.extend(int(v, n));
            }
            d
        };
        for little in [true, false] {
            assert!((exif_dpi(&exif(little)).unwrap() - 299.7).abs() < 0.1);
        }
        let p = std::env::temp_dir().join(format!("ocr-hotfolder-test-dpi-{}", std::process::id()));
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe0, 0, 16];
        jpeg.extend(b"JFIF\0\x01\x01\x01\x01\x2c\x01\x2c\0\0");
        std::fs::write(&p, &jpeg).unwrap();
        assert_eq!(stored_dpi(&p), Some(300.0));
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x09pHYs".to_vec();
        png.extend([0, 0, 0x2e, 0x23, 0, 0, 0x2e, 0x23, 1, 0, 0, 0, 0]);
        std::fs::write(&p, &png).unwrap();
        assert!((stored_dpi(&p).unwrap() - 300.0).abs() < 0.1);
        let _ = std::fs::remove_file(&p);
        let ink = image::RgbaImage::from_fn(2, 1, |x, _| image::Rgba([0, 0, 0, x as u8 * 255]));
        assert_eq!(on_white(ink.into()).into_raw(), [255, 255, 255, 0, 0, 0]);
    }

    #[test]
    fn computer_made_pdfs_are_not_turned_into_pictures() {
        let d = std::env::temp_dir().join(format!("ocr-hotfolder-test-digital-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("out")).unwrap();
        let path = d.join("letter.pdf");
        std::fs::write(&path, crate::pdfin::tests::sample_pdf(120.0, false)).unwrap();
        let out = |format, password: &str| Output {
            format,
            folder: d.join("out").display().to_string(),
            pdf: PdfOptions { password: password.into(), ..Default::default() },
            ..Default::default()
        };
        let job = DocJob {
            task: Task { outputs: vec![out(Format::Pdf, ""), out(Format::Pdf, "secret"), out(Format::Txt, "")], ..Default::default() },
            files: vec![InputFile { path: path.clone(), rel_dir: PathBuf::new(), stem: "letter".into(), ext: "pdf".into(), key: String::new() }],
            name: "letter".into(),
            ext: "pdf".into(),
            number: 1,
            rel_dir: PathBuf::new(),
            progress: Arc::default(),
        };
        let r = process(&job, &AtomicBool::new(false));
        assert_eq!((r.errors, r.pages, r.outputs.len()), (0, 1, 3), "{:?}", r.log);
        assert_eq!(std::fs::read(&r.outputs[0]).unwrap(), std::fs::read(&path).unwrap());
        assert!(PdfFile::open(&r.outputs[1], false).is_err(), "needs its password");
        assert!(std::fs::read_to_string(&r.outputs[2]).unwrap().contains("ten blue chairs"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
