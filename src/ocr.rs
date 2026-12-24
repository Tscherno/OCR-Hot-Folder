//! Built-in OCR engine (no external programs). Neural models in ONNX format
//! (PaddleOCR PP-OCRv3/v5, Apache-2.0) run in-process with the pure-Rust `rten`
//! runtime. Text detection: DB segmentation map → connected components → boxes.
//! Text recognition: CTC line recogniser for Latin script (incl. ä ö ü ß é …).
//! Page orientation: 4-class classifier. Everything else is our own code.

use crate::tr;
use image::{imageops, GrayImage, Rgb, RgbImage};
use rten::Model;
use rten_tensor::prelude::*;
use rten_tensor::Tensor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug, Default)]
pub struct Word {
    pub text: String,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub conf: f32,
    /// Printed in bold (font style analysis, layout.rs).
    pub bold: bool,
    /// Numeric readings disagree across crops or confidence is low.
    pub check_number: bool,
    /// Has clearly printed letters that the languages of the task do not have.
    pub foreign: bool,
    /// Other readings of this region, kept until the page language is known.
    pub evidence: Vec<crate::quality::Reading>,
}

/// What a line is on the page (document analysis, see layout.rs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineRole {
    #[default]
    Body,
    Header,
    Footer,
    Footnote,
    ListItem,
    Toc,
    Barcode,
    Table,
}

/// A table found on the page: rows of cells, placed at its top edge.
#[derive(Clone, Debug, Default)]
pub struct Table {
    pub y0: f32,
    pub y1: f32,
    pub rows: Vec<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub words: Vec<Word>,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub role: LineRole,
    /// Direction of vertical margin text in page coordinates (-1 up, 1 down).
    pub vertical: i8,
}

impl Line {
    pub fn text(&self) -> String {
        self.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
    }
    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }
}

/// Recognised text of one page, in pixel coordinates of the page image.
#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct PageText {
    pub width: u32,
    pub height: u32,
    pub lines: Vec<Line>,
    pub tables: Vec<Table>,
    /// Certainty of the words left out as unreadable, see `quality::drop_noise`.
    pub left_out: Vec<f32>,
}

impl PageText {
    /// Plain text: lines in reading order, a blank line between paragraphs
    /// (vertical gap larger than 1.2 × line height, or a clear indent jump).
    pub fn plain_text(&self) -> String {
        let mut s = String::new();
        let mut heights: Vec<f32> = self.lines.iter().map(|l| l.height()).collect();
        heights.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = heights.get(heights.len() / 2).copied().unwrap_or(20.0).max(1.0);
        let mut prev: Option<&Line> = None;
        for l in &self.lines {
            if let Some(p) = prev {
                let gap = l.y0 - p.y1;
                if gap > median * 1.2 {
                    s.push('\n');
                }
            }
            s.push_str(&l.text());
            s.push('\n');
            prev = Some(l);
        }
        s
    }

    pub fn mean_confidence(&self) -> f32 {
        let ws: Vec<f32> = self.lines.iter().flat_map(|l| l.words.iter().map(|w| w.conf)).chain(self.left_out.iter().copied()).collect();
        if ws.is_empty() { 0.0 } else { ws.iter().sum::<f32>() / ws.len() as f32 }
    }
}

#[derive(Clone, Debug)]
pub struct OcrParams {
    pub quality: bool,
    pub collect_evidence: bool,
    pub thorough: bool,
    /// Probability above which a pixel counts as text (0.3).
    pub det_threshold: f32,
    /// Mean probability a text box needs (0.6).
    pub box_threshold: f32,
    /// Box enlargement (1.5).
    pub unclip_ratio: f32,
    /// Longest image side for detection (0 = by speed setting).
    pub max_side: u32,
    /// Read only boxes that touch one of these bands (top, bottom); empty = the whole page.
    pub bands: Vec<(f32, f32)>,
    /// Letters beyond A–Z the document languages use (the language alphabet). None = any.
    pub lang_letters: Option<String>,
}

/// Non-ASCII letters of each language's alphabet (None: a language without a list, every letter is possible).
pub fn language_letters(langs: &[String]) -> Option<String> {
    let mut s = String::new();
    for l in langs {
        s.push_str(match l.as_str() {
            "deu" => "äöüÄÖÜß",
            "eng" | "lat" | "ind" | "msa" => "",
            "fra" => "àâæçéèêëîïôœùûüÿÀÂÆÇÉÈÊËÎÏÔŒÙÛÜŸ",
            "ita" => "àèéìíîòóùúÀÈÉÌÍÎÒÓÙÚ",
            "spa" => "áéíñóúüÁÉÍÑÓÚÜ",
            "nld" => "áéèëïóöüÁÉÈËÏÓÖÜ",
            "por" => "ãáâàçéêíóôõúüÃÁÂÀÇÉÊÍÓÔÕÚÜ",
            "pol" => "ąćęłńóśźżĄĆĘŁŃÓŚŹŻ",
            "ces" => "áčďéěíňóřšťúůýžÁČĎÉĚÍŇÓŘŠŤÚŮÝŽ",
            "slk" => "áäčďéíĺľňóôŕšťúýžÁÄČĎÉÍĹĽŇÓÔŔŠŤÚÝŽ",
            "hun" => "áéíóöőúüűÁÉÍÓÖŐÚÜŰ",
            "ron" => "ăâîșțşţĂÂÎȘȚŞŢ",
            "hrv" | "slv" => "čćđšžČĆĐŠŽ",
            "dan" | "nor" => "æøåÆØÅéÉ",
            "swe" => "åäöÅÄÖé",
            "fin" => "äöåÄÖÅ",
            "est" => "äöõüšžÄÖÕÜŠŽ",
            "lav" => "āčēģīķļņšūžĀČĒĢĪĶĻŅŠŪŽ",
            "lit" => "ąčęėįšųūžĄČĘĖĮŠŲŪŽ",
            "tur" => "çğıöşüÇĞİÖŞÜ",
            "isl" => "áðéíóúýþæöÁÐÉÍÓÚÝÞÆÖ",
            "gle" => "áéíóúÁÉÍÓÚ",
            "cym" => "âêîôûŵŷäëïöüÂÊÎÔÛŴŶ",
            "afr" => "êëîïôûéèÊËÎÏÔÛÉÈ",
            _ => return None,
        });
    }
    Some(s)
}

impl Default for OcrParams {
    fn default() -> Self {
        OcrParams {
            quality: false,
            collect_evidence: false,
            thorough: true,
            det_threshold: 0.3,
            box_threshold: 0.6,
            unclip_ratio: 1.5,
            max_side: 0,
            bands: Vec::new(),
            lang_letters: None,
        }
    }
}

/// A model that pages can do without. Loaded when it is first needed; a failure is said once
/// and tried again with the next page, so a missing file can be put in place at any time.
struct Extra {
    name: &'static str,
    model: OnceLock<Model>,
    failed: std::sync::atomic::AtomicBool,
}

impl Extra {
    fn new(name: &'static str) -> Self {
        Extra { name, model: OnceLock::new(), failed: Default::default() }
    }

    fn get(&self, dir: &std::path::Path) -> Option<&Model> {
        if self.model.get().is_none() {
            match load(dir, self.name) {
                Ok(m) => drop(self.model.set(m)),
                Err(e) if !self.failed.swap(true, std::sync::atomic::Ordering::Relaxed) => eprintln!("{}", crate::i18n::warning(e)),
                Err(_) => {}
            }
        }
        self.model.get()
    }
}

pub struct Models {
    det_fast: Model,
    det_thorough: Extra,
    rec: Model,
    dict: Vec<String>,
    orientation: Extra,
    unwarp: Extra,
    dir: PathBuf,
}

static MODELS: Mutex<Option<Arc<Models>>> = Mutex::new(None);

/// Where the model files are: HF_MODELS_DIR, next to the program, ./models, or the source folder.
pub fn models_dir() -> PathBuf {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(d) = std::env::var("HF_MODELS_DIR") {
        cands.push(PathBuf::from(d));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            cands.push(d.join("models"));
            cands.push(d.join("../../models"));
        }
    }
    cands.push(PathBuf::from("models"));
    cands.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("models"));
    cands.into_iter().find(|d| d.join("latin_rec.onnx").exists()).unwrap_or_else(|| PathBuf::from("models"))
}

fn load(dir: &std::path::Path, name: &str) -> Result<Model, String> {
    Model::load_file(dir.join(name)).map_err(|e| tr!("the model {name} cannot be loaded: {e}", "das Modell {name} kann nicht geladen werden: {e}"))
}

/// The models, loaded when they are first needed. A failure is not remembered: files that
/// were missing can be put in place without a restart.
pub fn models() -> Result<Arc<Models>, String> {
    let mut loaded = MODELS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = &*loaded {
        return Ok(m.clone());
    }
    let dir = models_dir();
    let dict: Vec<String> = std::fs::read_to_string(dir.join("latin_dict.txt"))
        .map_err(|e| tr!("the character list is missing in {}: {e}", "die Zeichenliste fehlt in {}: {e}"; dir.display()))?
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    let m = Arc::new(Models {
        det_fast: load(&dir, "det_v3.onnx")?,
        det_thorough: Extra::new("det_v5.onnx"),
        rec: load(&dir, "latin_rec.onnx")?,
        dict,
        orientation: Extra::new("docori_PP-LCNet_x1_0_doc_ori.onnx"),
        unwarp: Extra::new("uvdoc.onnx"),
        dir,
    });
    *loaded = Some(m.clone());
    Ok(m)
}

pub fn status() -> serde_json::Value {
    let dir = models_dir();
    let f = |n: &str| dir.join(n).metadata().map(|m| m.len()).unwrap_or(0);
    serde_json::json!({
        "dir": dir.display().to_string(),
        "detectionFast": f("det_v3.onnx"),
        "detectionThorough": f("det_v5.onnx"),
        "recognition": f("latin_rec.onnx"),
        "orientation": f("docori_PP-LCNet_x1_0_doc_ori.onnx"),
        "unwarp": f("uvdoc.onnx"),
        "ready": f("det_v3.onnx") > 0 && f("latin_rec.onnx") > 0 && dir.join("latin_dict.txt").exists(),
    })
}

/// The large page-sized model runs (text detection, unwarping) take gigabytes each and
/// already use every core: one at a time across all documents being processed. Measured:
/// two at once are not faster, but need twice the memory.
static HEAVY: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn run_heavy(model: &Model, shape: [usize; 4], data: Vec<f32>) -> Result<(Vec<usize>, Vec<f32>), String> {
    let _one = HEAVY.lock().unwrap_or_else(|e| e.into_inner());
    run(model, shape, data)
}

fn run(model: &Model, shape: [usize; 4], data: Vec<f32>) -> Result<(Vec<usize>, Vec<f32>), String> {
    let input = Tensor::from_data(&shape, data);
    let out: Tensor<f32> = model
        .run_one(input.view().into(), None)
        .map_err(|e| tr!("The recognition failed: {e}", "Erkennung fehlgeschlagen: {e}"))?
        .try_into()
        .map_err(|e: rten::TryFromValueError| e.to_string())?;
    Ok((out.shape().to_vec(), out.to_vec()))
}

/// Pixels the text detection sees at once. Its memory grows with them, about 1 KiB each:
/// a whole page of 1700 × 2400 takes 3.6 GB.
const DETECT_PIXELS: usize = 1_600_000;
/// Raster of the model's input sizes.
const CELL: usize = 32;
/// What a strip sees beyond its own part (in cells), so text at the edge is judged with its
/// surroundings.
const MARGIN: usize = 2;

/// Overlapping strips over rows of cells, at most `limit` cells high: (first, end, own part
/// from, to). `ink` is the number of printed cells in each row: strips meet where little or
/// nothing is printed, so that they do not cut through large letters.
fn strips(ink: &[usize], limit: usize) -> Vec<(usize, usize, usize, usize)> {
    let limit = limit.max(4 * MARGIN);
    let mut parts = Vec::new();
    let mut from = 0;
    loop {
        let start = from - from.min(MARGIN);
        if start + limit >= ink.len() {
            parts.push((start, ink.len(), from, ink.len()));
            return parts;
        }
        let last = start + limit - MARGIN;
        let first = from + ((last - from) * 2 / 3).max(1);
        // A row boundary cuts nothing if the row on either side is empty.
        let cost = |to: usize| (ink[to - 1].min(ink[to]), ink[to - 1] + ink[to]);
        let to = (first..=last).rev().min_by_key(|&to| cost(to)).unwrap_or(last);
        parts.push((start, to + MARGIN, from, to));
        from = to;
    }
}

/// The areas with anything on them: common columns, and groups of rows between empty bands,
/// in cells with a margin. Also the number of printed cells in each row of the page.
/// Empty paper need not go through the model.
fn printed_areas(img: &RgbImage) -> (std::ops::Range<usize>, Vec<std::ops::Range<usize>>, Vec<usize>) {
    /// Range of a colour within a cell up to which it counts as empty paper (noise, shading).
    const EMPTY: u8 = 10;
    let (cw, ch) = (img.width() as usize / CELL, img.height() as usize / CELL);
    let mut range = vec![[(u8::MAX, 0u8); 3]; cw * ch];
    for (x, y, p) in img.enumerate_pixels() {
        let (cx, cy) = (x as usize / CELL, y as usize / CELL);
        if cx < cw && cy < ch {
            for (r, &v) in range[cy * cw + cx].iter_mut().zip(&p.0) {
                *r = (r.0.min(v), r.1.max(v));
            }
        }
    }
    let printed = |cx: usize, cy: usize| range[cy * cw + cx].iter().any(|(lo, hi)| hi - lo > EMPTY);
    let ink: Vec<usize> = (0..ch).map(|y| (0..cw).filter(|&x| printed(x, y)).count()).collect();
    let columns: Vec<usize> = (0..cw).filter(|&x| (0..ch).any(|y| printed(x, y))).collect();
    let (Some(&left), Some(&right)) = (columns.first(), columns.last()) else { return (0..0, vec![], ink) };
    let mut rows: Vec<std::ops::Range<usize>> = Vec::new();
    for y in (0..ch).filter(|&y| ink[y] > 0) {
        let r = y.saturating_sub(MARGIN)..(y + 1 + MARGIN).min(ch);
        match rows.last_mut() {
            Some(last) if r.start <= last.end => last.end = r.end,
            _ => rows.push(r),
        }
    }
    (left.saturating_sub(MARGIN)..(right + 1 + MARGIN).min(cw), rows, ink)
}

/// Text probability of every pixel (rows, columns, values). Runs the model on the printed
/// parts of the page only, large ones strip by strip.
fn text_map(model: &Model, img: &RgbImage) -> Result<(usize, usize, Vec<f32>), String> {
    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const STD: [f32; 3] = [0.229, 0.224, 0.225];
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut map = vec![0f32; w * h];
    let (columns, areas, ink) = printed_areas(img);
    let (x0, pw) = (columns.start * CELL, columns.len() * CELL);
    for area in areas {
        let top = area.start * CELL;
        for part in strips(&ink[area], DETECT_PIXELS / pw / CELL) {
            let (start, end, from, to) = (part.0 * CELL, part.1 * CELL, part.2 * CELL, part.3 * CELL);
            let rows = end - start;
            let part = imageops::crop_imm(img, x0 as u32, (top + start) as u32, pw as u32, rows as u32).to_image();
            let (shape, prob) = run_heavy(model, [1, 3, rows, pw], to_chw(&part, MEAN, STD))?;
            if shape[shape.len() - 2..] != [rows, pw] {
                return Err(tr!("unexpected size of the model output", "unerwartete Größe der Modellausgabe"));
            }
            for y in from..to {
                let at = (top + y) * w + x0;
                map[at..at + pw].copy_from_slice(&prob[(y - start) * pw..(y - start + 1) * pw]);
            }
        }
    }
    Ok((h, w, map))
}

#[cfg(test)]
mod strip_tests {
    use super::*;

    #[test]
    fn strips_cover_the_page_once() {
        assert_eq!(strips(&[1; 25], 31), [(0, 25, 0, 25)]);
        for n in 1..130 {
            for limit in [3, 9, 21, 31] {
                let ink: Vec<usize> = (0..n).map(|i| i * 7 % 5).collect();
                let mut next = 0;
                for (start, end, from, to) in strips(&ink, limit) {
                    assert!(from == next && to > from && end <= n && end - start <= limit.max(4 * MARGIN));
                    assert!(from == 0 || from - start == MARGIN);
                    assert!(to == n || end - to == MARGIN);
                    next = to;
                }
                assert_eq!(next, n);
            }
        }
        // They meet in the gap, not inside the print.
        let mut ink = vec![9; 60];
        ink[24] = 0;
        assert!([24, 25].contains(&strips(&ink, 31)[0].3));
    }

    #[test]
    fn empty_paper_is_left_out() {
        let mut img = RgbImage::from_pixel(640, 960, Rgb([240, 238, 235]));
        assert!(printed_areas(&img).1.is_empty());
        // Faint or coloured print counts, slight shading does not.
        img.put_pixel(200, 100, Rgb([240, 238, 222]));
        img.put_pixel(300, 800, Rgb([30, 30, 30]));
        img.put_pixel(600, 500, Rgb([232, 230, 227]));
        let (columns, rows, ink) = printed_areas(&img);
        assert_eq!((ink[3], ink[15], ink[25]), (1, 0, 1));
        assert_eq!(columns, 4..12);
        assert_eq!(rows, [1..6, 23..28]);
    }
}

/// CHW tensor data in BGR order with per-channel mean/std.
fn to_chw(img: &RgbImage, mean: [f32; 3], std: [f32; 3]) -> Vec<f32> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut v = vec![0f32; 3 * w * h];
    for (x, y, p) in img.enumerate_pixels() {
        let i = y as usize * w + x as usize;
        let bgr = [p.0[2], p.0[1], p.0[0]];
        for c in 0..3 {
            v[c * w * h + i] = (bgr[c] as f32 / 255.0 - mean[c]) / std[c];
        }
    }
    v
}

#[derive(Clone, Copy, Debug)]
struct Boxf {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

// A tall detection beside several short rows must not group overlapping
// text boxes on the same PDF baseline. This also protects word positions.
fn row_compatible(row: &[Boxf], b: &Boxf) -> bool {
    let bh = b.y1 - b.y0;
    row.iter().all(|other| {
        let oh = other.y1 - other.y0;
        let shared = b.x1.min(other.x1) - b.x0.max(other.x0);
        let width = (b.x1 - b.x0).min(other.x1 - other.x0);
        let dy = ((other.y0 + other.y1) - (b.y0 + b.y1)).abs() * 0.5;
        (oh.max(bh) <= 2.8 * oh.min(bh) || dy < 0.48 * oh.min(bh)) && (shared < width * 0.35 || dy < 0.35 * oh.min(bh))
    })
}

// Keep a real crop's text and geometry. Every word at its position
// needs a second witness, even if the other crops disagree elsewhere.
fn confirmed_line(options: &[Line]) -> Option<&Line> {
    let mean = |line: &Line| line.words.iter().map(|w| w.conf).sum::<f32>() / line.words.len().max(1) as f32;
    options
        .iter()
        .filter(|line| {
            !line.words.is_empty()
                && line.words.iter().enumerate().all(|(i, w)| {
                    options
                        .iter()
                        .filter(|v| v.words.len() == line.words.len() && v.words[i].text == w.text)
                        .take(2)
                        .count()
                        == 2
                })
        })
        .max_by(|a, b| mean(a).total_cmp(&mean(b)))
}

#[test]
fn never_invent_line_from_individual_votes() {
    let row = |s: &str| Line {
        words: s
            .split_whitespace()
            .map(|t| Word {
                text: t.into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let lines = [row("A B C"), row("A D C"), row("F B C")];
    assert_eq!(confirmed_line(&lines).unwrap().text(), "A B C");
    assert!(confirmed_line(&[row("A B X"), row("A D C"), row("F B C")]).is_none());
}

impl Models {
    fn det_model(&self, thorough: bool) -> &Model {
        if thorough {
            if let Some(m) = self.det_thorough.get(&self.dir) {
                return m;
            }
        }
        &self.det_fast
    }

    /// Text boxes on the page (pixel coordinates).
    fn detect(&self, img: &RgbImage, p: &OcrParams) -> Result<Vec<Boxf>, String> {
        let max_side = if p.max_side > 0 { p.max_side } else if p.thorough { 2400 } else { 1600 };
        let (w, h) = img.dimensions();
        let scale = (max_side as f32 / w.max(h) as f32).min(1.0);
        let r32 = |v: f32| (((v / 32.0).round() as u32).max(1)) * 32;
        let (nw, nh) = (r32(w as f32 * scale), r32(h as f32 * scale));
        let small = imageops::resize(img, nw, nh, imageops::FilterType::Triangle);
        let (ph, pw, prob) = text_map(self.det_model(p.thorough), &small)?;
        let (rx, ry) = (w as f32 / pw as f32, h as f32 / ph as f32);
        // Connected components of the thresholded probability map.
        let mut seen = vec![false; pw * ph];
        let mut boxes = Vec::new();
        let mut stack = Vec::new();
        for start in 0..pw * ph {
            if seen[start] || prob[start] <= p.det_threshold {
                continue;
            }
            seen[start] = true;
            stack.push(start);
            let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
            let (mut sum, mut n) = (0f32, 0usize);
            while let Some(i) = stack.pop() {
                let (x, y) = (i % pw, i / pw);
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
                sum += prob[i];
                n += 1;
                let mut push = |j: usize| {
                    if !seen[j] && prob[j] > p.det_threshold {
                        seen[j] = true;
                        stack.push(j);
                    }
                };
                if x > 0 { push(i - 1); }
                if x + 1 < pw { push(i + 1); }
                if y > 0 { push(i - pw); }
                if y + 1 < ph { push(i + pw); }
            }
            let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
            if n < 6 || bh < 2.0 || sum / (n as f32) < p.box_threshold {
                continue;
            }
            // Enlarge the shrunk text kernel ("unclip").
            let d = bw * bh * p.unclip_ratio / (2.0 * (bw + bh));
            boxes.push(Boxf {
                x0: ((x0 as f32 - d) * rx).max(0.0),
                y0: ((y0 as f32 - d) * ry).max(0.0),
                x1: ((x1 as f32 + 1.0 + d) * rx).min(w as f32),
                y1: ((y1 as f32 + 1.0 + d) * ry).min(h as f32),
            });
        }
        Ok(boxes)
    }

    /// Recognise one text box; returns the line with word boxes.
    fn recognize(&self, img: &RgbImage, b: Boxf, p: &OcrParams) -> Result<Line, String> {
        self.recognize_scaled(img, b, p, 1.0, false)
    }

    /// Recognise one text box, stretched horizontally by `xscale` (more time steps for
    /// narrow, repeated characters such as "0000").
    fn recognize_scaled(&self, img: &RgbImage, b: Boxf, p: &OcrParams, xscale: f32, strengthen: bool) -> Result<Line, String> {
        let (cx, cy) = (b.x0.floor() as u32, b.y0.floor() as u32);
        let cw = (b.x1.ceil() as u32).saturating_sub(cx).max(1).min(img.width() - cx);
        let ch = (b.y1.ceil() as u32).saturating_sub(cy).max(1).min(img.height() - cy);
        let crop = imageops::crop_imm(img, cx, cy, cw, ch).to_image();
        let th = 48u32;
        let nw = ((th as f32 * cw as f32 / ch as f32 * xscale).ceil() as u32).clamp(16, 4000);
        let mut line = imageops::resize(&crop, nw, th, imageops::FilterType::Triangle);
        if strengthen {
            crate::quality::strengthen(&mut line);
        }
        let data = to_chw(&line, [0.5; 3], [0.5; 3]);
        let (shape, out) = run(&self.rec, [1, 3, th as usize, nw as usize], data)?;
        let (t_len, classes) = (shape[1], shape[2]);
        let has_space = classes == self.dict.len() + 2;
        let class_char = |k: usize| -> Option<String> {
            if k == 0 {
                None
            } else if has_space && k == classes - 1 {
                Some(" ".into())
            } else {
                self.dict.get(k - 1).cloned()
            }
        };
        let usable = |s: &str| -> bool {
            let c = s.chars().next().unwrap_or(' ');
            if c == ' ' {
                return true;
            }
            // Letters outside the document languages' alphabet are not used.
            if let Some(ll) = &p.lang_letters {
                if c.is_alphabetic() && !c.is_ascii() && !ll.contains(c) {
                    return false;
                }
            }
            true
        };
        // Probabilities may be logits in some exports: squash into 0..1.
        let norm = |v: f32| if (0.0..=1.0).contains(&v) { v } else { 1.0 / (1.0 + (-v).exp()) };
        // Greedy CTC decoding; excluded letters leave the place to the next best one.
        let mut chars: Vec<(String, f32, f32, bool)> = Vec::new(); // (text, x position in line px, prob, foreign)
        let mut last = 0usize;
        for t in 0..t_len {
            let row = &out[t * classes..(t + 1) * classes];
            let mut best = 0usize;
            let mut bp = f32::MIN;
            let mut top = (0, f32::MIN);
            for (k, &v) in row.iter().enumerate() {
                if v > top.1 {
                    top = (k, v);
                }
                if v > bp && (k == 0 || class_char(k).map(|s| usable(&s)).unwrap_or(false)) {
                    bp = v;
                    best = k;
                }
            }
            if best != 0 && best != last {
                if let Some(s) = class_char(best) {
                    let x = (t as f32 + 0.5) / t_len as f32 * nw as f32;
                    // The clearly read letter itself is not in the languages of the task.
                    chars.push((s, x, bp, top.0 != best && top.0 != 0 && norm(top.1) >= 0.8));
                }
            }
            last = best;
        }
        let sx = cw as f32 / nw as f32;
        let char_w = if chars.len() > 1 { (chars.last().unwrap().1 - chars[0].1) / (chars.len() - 1) as f32 } else { nw as f32 / 4.0 } * sx;
        let mut words = Vec::new();
        let mut cur: Vec<&(String, f32, f32, bool)> = Vec::new();
        let flush = |cur: &mut Vec<&(String, f32, f32, bool)>, words: &mut Vec<Word>| {
            if cur.is_empty() {
                return;
            }
            let text: String = cur.iter().map(|c| c.0.as_str()).collect();
            let conf = cur.iter().map(|c| norm(c.2)).sum::<f32>() / cur.len() as f32;
            let x0 = cx as f32 + cur[0].1 * sx - char_w * 0.5;
            let x1 = cx as f32 + cur[cur.len() - 1].1 * sx + char_w * 0.5;
            words.push(Word {
                text,
                x0: x0.max(b.x0),
                y0: b.y0,
                x1: x1.min(b.x1),
                y1: b.y1,
                conf,
                bold: false,
                check_number: false,
                foreign: cur.iter().any(|c| c.3),
                evidence: Vec::new(),
            });
            cur.clear();
        };
        for c in &chars {
            if c.0 == " " {
                flush(&mut cur, &mut words);
            } else {
                cur.push(c);
            }
        }
        flush(&mut cur, &mut words);
        words.retain(|w| !w.text.trim().is_empty());
        Ok(Line { words, x0: b.x0, y0: b.y0, x1: b.x1, y1: b.y1, role: LineRole::Body, vertical: 0 })
    }

    /// Number of places with text, on a quick look.
    pub fn text_lines(&self, img: &RgbImage) -> Option<usize> {
        self.detect(img, &OcrParams { max_side: 960, thorough: false, ..Default::default() }).ok().map(|b| b.len())
    }

    /// Page orientation: 0, 90, 180 or 270 degrees the page is turned.
    pub fn orientation(&self, img: &RgbImage) -> Option<u32> {
        let m = self.orientation.get(&self.dir)?;
        let (w, h) = img.dimensions();
        let s = 256.0 / w.min(h) as f32;
        let r = imageops::resize(img, ((w as f32 * s) as u32).max(224), ((h as f32 * s) as u32).max(224), imageops::FilterType::Triangle);
        let c = imageops::crop_imm(&r, (r.width() - 224) / 2, (r.height() - 224) / 2, 224, 224).to_image();
        // This classifier is fed RGB.
        let mut rgb = c.clone();
        for p in rgb.pixels_mut() {
            p.0.swap(0, 2);
        }
        let (_, out) = run(m, [1, 3, 224, 224], to_chw(&rgb, [0.485, 0.456, 0.406], [0.229, 0.224, 0.225])).ok()?;
        let best = out.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap())?.0;
        Some([0, 90, 180, 270][best.min(3)])
    }

    /// Straighten curved text lines and perspective (trapezoid) distortion with the
    /// document unwarping model (UVDoc, outputs the corrected image). None when missing.
    pub fn unwarp(&self, img: &RgbImage) -> Option<RgbImage> {
        let m = self.unwarp.get(&self.dir)?;
        let (w, h) = img.dimensions();
        let n = (w * h) as usize;
        let mut v = vec![0f32; 3 * n];
        for (x, y, p) in img.enumerate_pixels() {
            let i = (y * w + x) as usize;
            for c in 0..3 {
                v[c * n + i] = p.0[c] as f32 / 255.0;
            }
        }
        let (shape, out) = run_heavy(m, [1, 3, h as usize, w as usize], v).ok()?;
        let (oh, ow) = (shape[2], shape[3]);
        let on = oh * ow;
        let mut res = RgbImage::new(ow as u32, oh as u32);
        for (x, y, p) in res.enumerate_pixels_mut() {
            let i = y as usize * ow + x as usize;
            for c in 0..3 {
                p.0[c] = (out[c * on + i] * 255.0).clamp(0.0, 255.0) as u8;
            }
        }
        Some(res)
    }

    /// Recognise a whole page.
    pub fn recognize_page(&self, img: &RgbImage, p: &OcrParams) -> Result<PageText, String> {
        let mut boxes = self.detect(img, p)?;
        if !p.bands.is_empty() {
            boxes.retain(|b| p.bands.iter().any(|&(top, bottom)| b.y1 >= top && b.y0 <= bottom));
        }
        boxes.sort_by(|a, b| (a.y0 + a.y1).partial_cmp(&(b.y0 + b.y1)).unwrap());
        // Rows: boxes that overlap vertically by more than half the smaller height.
        let mut rows: Vec<Vec<Boxf>> = Vec::new();
        for b in boxes {
            let placed = rows.iter_mut().find(|r| {
                let a = r[0];
                let ov = a.y1.min(b.y1) - a.y0.max(b.y0);
                ov > 0.5 * (a.y1 - a.y0).min(b.y1 - b.y0)
                    && (!p.quality || row_compatible(r, &b))
            });
            match placed {
                Some(r) => r.push(b),
                None => rows.push(vec![b]),
            }
        }
        for r in rows.iter_mut() {
            r.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap());
        }
        // The boxes are read in parallel in the models' own thread pool (their runs then work
        // inline on the same threads, nothing is oversubscribed). Each box is read exactly as
        // one by one, so the result is the same; measured 1.4× (thorough) to 3.6× (fast) faster.
        let flat: Vec<Boxf> = rows.iter().flatten().copied().collect();
        let read: Vec<Result<Line, String>> = {
            use rayon::prelude::*;
            rten::thread_pool().run(|| flat.par_iter().map(|&b| self.read_box(img, b, p)).collect())
        };
        let mut read = read.into_iter();
        let mut lines = Vec::new();
        for r in rows {
            let mut line = Line { x0: f32::MAX, y0: f32::MAX, x1: 0.0, y1: 0.0, words: vec![], role: LineRole::Body, vertical: 0 };
            for b in r {
                // The first error in reading order, as when read one by one.
                let l = read.next().expect("one reading per box")?;
                line.words.extend(l.words);
                line.x0 = line.x0.min(b.x0);
                line.y0 = line.y0.min(b.y0);
                line.x1 = line.x1.max(b.x1);
                line.y1 = line.y1.max(b.y1);
            }
            if !line.words.is_empty() {
                lines.push(line);
            }
        }
        lines.sort_by(|a, b| a.y0.partial_cmp(&b.y0).unwrap());
        Ok(PageText { width: img.width(), height: img.height(), lines, tables: vec![], left_out: vec![] })
    }

    /// Correct the local tilt of a single low-confidence line, e.g. one of
    /// several slips on a page. Only the recognizer sees this crop.
    fn sloping_text(&self, img: &RgbImage, b: Boxf, p: &OcrParams, line: &Line) -> Option<Line> {
        let (bw, bh) = (b.x1 - b.x0, b.y1 - b.y0);
        if !(14.0..=170.0).contains(&bh) || bw < 5.0 * bh || bw > 1800.0 {
            return None;
        }
        let text = line.text();
        let mean = |l: &Line| l.words.iter().map(|w| w.conf).sum::<f32>() / l.words.len().max(1) as f32;
        let old = mean(line);
        if old >= 0.945
            || text.chars().any(|c| c.is_numeric() || matches!(c, '@' | '/' | '_'))
            || text.chars().filter(|c| c.is_alphabetic()).count() < 10
        {
            return None;
        }
        let x = b.x0 as u32;
        let y = (b.y0 - bh * 0.55).max(0.0) as u32;
        let w = (b.x1 as u32).min(img.width()).saturating_sub(x);
        let h = ((b.y1 + bh * 0.55) as u32).min(img.height()).saturating_sub(y);
        if w < 10 || h < 10 {
            return None;
        }
        let crop = imageops::crop_imm(img, x, y, w, h).to_image();
        let angle = skew_angle(&crop, 5.0);
        let drift = bw * angle.to_radians().tan().abs();
        if angle.abs() < 0.65 || drift < 0.15 * bh || drift > 0.67 * bh {
            return None;
        }
        let aligned = rotate_small(&crop, angle);
        let cy = (b.y0 + b.y1) * 0.5 - y as f32;
        let height = (bh - drift).max(0.54 * bh);
        let mut options = Vec::new();
        for (pad, stretch) in [(0.48, 1.0), (0.54, 1.0), (0.58, 1.17)] {
            let src = Boxf {
                x0: 0.,
                x1: w as f32,
                y0: (cy - pad * height).max(0.),
                y1: (cy + pad * height).min(h as f32),
            };
            let Ok(v) = self.recognize_scaled(&aligned, src, p, stretch, false) else {
                continue;
            };
            let t = v.text();
            if mean(&v) < 0.88 || t.chars().any(|c| c.is_numeric() || matches!(c, '@' | '/' | '_')) {
                continue;
            }
            options.push(v);
        }
        let mut v = confirmed_line(&options)?.clone();
        let t = v.text();
        let normalized = |s: &str| {
            s.chars()
                .filter(|c| c.is_alphabetic())
                .flat_map(char::to_lowercase)
                .collect::<Vec<_>>()
        };
        let (a, z) = (normalized(&text), normalized(&t));
        if mean(&v) < 0.925
            || mean(&v) < old + 0.03
            || t == text
            // Long joined strings can lose several letters at both ends.
            // Permit up to 20% length change on such lines, capped at six.
            || z.len().abs_diff(a.len()) > (a.len() / 5).clamp(4, 6)
            || edit_distance(&a, &z) * 3 > a.len()
        {
            return None;
        }
        for word in &mut v.words {
            word.x0 += x as f32;
            word.x1 += x as f32;
            word.y0 = b.y0;
            word.y1 = b.y1;
        }
        (v.x0, v.y0, v.x1, v.y1) = (b.x0, b.y0, b.x1, b.y1);
        Some(v)
    }

    /// Read one detected box: several cut-outs vote, the reading the others agree with most
    /// wins.
    fn read_box(&self, img: &RgbImage, b: Boxf, p: &OcrParams) -> Result<Line, String> {
        // Readings from several cut-outs; the most certain one wins. A little extra
        // margin around the detected box keeps the first/last character whole
        // (measured: "0150 0000" instead of "150 000").
        let bh = b.y1 - b.y0;
        let pad = |px: f32, py: f32| Boxf {
            x0: (b.x0 - bh * px).max(0.0),
            y0: (b.y0 - bh * py).max(0.0),
            x1: (b.x1 + bh * px).min(img.width() as f32),
            y1: (b.y1 + bh * py).min(img.height() as f32),
        };
        let conf = |l: &Line| if l.words.is_empty() { 0.0 } else { l.words.iter().map(|w| w.conf).sum::<f32>() / l.words.len() as f32 };
        let margin = pad(0.5, 0.2);
        let mut l = self.recognize(img, b, p)?;
        let text = l.text();
        // Runs of digits or doubled characters are where letters get swallowed.
        let tricky = text.chars().filter(|c| c.is_ascii_digit()).count() >= 3
            || text.chars().zip(text.chars().skip(1)).any(|(a, b)| a == b && a.is_alphanumeric());
        if p.thorough || tricky || (p.quality && conf(&l) < 0.90) {
            let mut cands: Vec<(Boxf, f32)> = vec![(margin, 1.0)];
            if p.thorough {
                cands.push((pad(0.3, 0.12), 1.0));
            }
            if p.thorough && tricky || (p.quality && (tricky || conf(&l) < 0.88)) {
                cands.push((margin, 1.35));
                cands.push((b, 1.35));
            }
            // Several readings vote (like combining several recognisers): the reading
            // the others agree with most wins; certainty only breaks ties.
            let mut readings: Vec<Line> = vec![l.clone()];
            // Two cut-outs that agree on every word with high certainty outvote any third one.
            // Then the other readings only cost time.
            let sure = |l: &Line| !l.words.is_empty() && l.words.iter().all(|w| w.conf >= 0.95);
            if !tricky && cands.len() > 1 && sure(&l) {
                if let Ok(v) = self.recognize_scaled(img, margin, p, 1.0, false) {
                    if sure(&v) && v.text() == text {
                        cands.clear();
                    } else {
                        cands.remove(0);
                    }
                    if !v.words.is_empty() {
                        readings.push(v);
                    }
                }
            }
            for (bb, xs) in cands {
                if let Ok(v) = self.recognize_scaled(img, bb, p, xs, false) {
                    if !v.words.is_empty() {
                        readings.push(v);
                    }
                }
            }
            // Some extra crops return a single weak character in an
            // otherwise empty region (e.g. a speck). Keep legitimate labels.
            if p.quality && l.words.is_empty() && readings.len() == 2 && readings[1].words.len() == 1 {
                let one = &readings[1].words[0];
                if one.conf < 0.6 && one.text.chars().count() == 1 && !one.text.chars().any(|c| c.is_numeric()) {
                    return Ok(l);
                }
            }
            // Filtered crops share the same distortion. Keep them out of
            // the line vote and use them as supporting evidence only.
            let mut strengthened = Vec::new();
            if p.quality && crate::quality::needs_stroke_retry(&readings) {
                for (bb, xs) in [(b, 1.0), (pad(0.24, 0.14), 1.0), (margin, 1.28), (pad(0.18, 0.27), 0.88)] {
                    if let Ok(v) = self.recognize_scaled(img, bb, p, xs, true) {
                        if !v.words.is_empty() && conf(&v) >= 0.78 {
                            strengthened.push(v);
                        }
                    }
                }
            }
            if readings.len() > 1 {
                let texts: Vec<Vec<char>> = readings.iter().map(|r| r.text().chars().collect()).collect();
                let mut best = (0usize, f32::MIN);
                for i in 0..readings.len() {
                    let agree: f32 = (0..readings.len())
                        .filter(|&j| j != i)
                        .map(|j| {
                            let d = edit_distance(&texts[i], &texts[j]) as f32;
                            1.0 - d / texts[i].len().max(texts[j].len()).max(1) as f32
                        })
                        .sum();
                    let score = agree + conf(&readings[i]) * 1.0;
                    if score > best.1 {
                        best = (i, score);
                    }
                }
                l = readings.swap_remove(best.0);
                if p.quality {
                    if p.collect_evidence {
                        crate::quality::record_readings(&mut l, &readings, &strengthened);
                    }
                    crate::quality::vote(&mut l, &readings);
                    if !strengthened.is_empty() {
                        crate::quality::check_strokes(&mut l, &readings, &strengthened);
                    }
                }
            }
        }
        if p.quality && p.thorough {
            if let Some(better) = self.sloping_text(img, b, p, &l) { l = better; }
        }
        for word in &mut l.words {
            word.check_number |= word.conf < 0.80 && word.text.chars().any(|c| c.is_ascii_digit());
        }
        Ok(l)
    }
}

/// Levenshtein distance between two character sequences.
pub fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

// ------------------------------------------------------------------ image helpers

pub fn rotate_quarter(img: &RgbImage, deg: u32) -> RgbImage {
    match deg {
        90 => imageops::rotate90(img),
        180 => imageops::rotate180(img),
        270 => imageops::rotate270(img),
        _ => img.clone(),
    }
}

/// Rotate by a small angle (degrees, counter-clockwise), white fill, bilinear.
pub fn rotate_small(img: &RgbImage, deg: f32) -> RgbImage {
    let (w, h) = img.dimensions();
    let (s, c) = (deg.to_radians().sin(), deg.to_radians().cos());
    let (cxf, cyf) = (w as f32 / 2.0, h as f32 / 2.0);
    let mut out = RgbImage::from_pixel(w, h, Rgb([255, 255, 255]));
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f32 - cxf, y as f32 - cyf);
            let sx = c * dx - s * dy + cxf;
            let sy = s * dx + c * dy + cyf;
            if sx < 0.0 || sy < 0.0 || sx >= (w - 1) as f32 || sy >= (h - 1) as f32 {
                continue;
            }
            let (x0, y0) = (sx as u32, sy as u32);
            let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
            let p = |xx, yy| img.get_pixel(xx, yy).0;
            let (a, b, cc, d) = (p(x0, y0), p(x0 + 1, y0), p(x0, y0 + 1), p(x0 + 1, y0 + 1));
            let mut px = [0u8; 3];
            for k in 0..3 {
                let v = a[k] as f32 * (1.0 - fx) * (1.0 - fy) + b[k] as f32 * fx * (1.0 - fy) + cc[k] as f32 * (1.0 - fx) * fy + d[k] as f32 * fx * fy;
                px[k] = v.round() as u8;
            }
            out.put_pixel(x, y, Rgb(px));
        }
    }
    out
}

/// How straight the text lines run: variance of the row projection of dark pixels
/// (higher = straighter, sharper lines), on a copy reduced to 1000 px.
pub fn line_straightness(img: &RgbImage) -> f64 {
    let g = imageops::grayscale(img);
    let s = (1000.0 / g.width().max(g.height()) as f32).min(1.0);
    let g: GrayImage = imageops::resize(&g, ((g.width() as f32 * s) as u32).max(1), ((g.height() as f32 * s) as u32).max(1), imageops::FilterType::Triangle);
    let thr = otsu(&g);
    let mut rows = vec![0f64; g.height() as usize];
    let mut n = 0f64;
    for (_, y, p) in g.enumerate_pixels() {
        if p.0[0] < thr {
            rows[y as usize] += 1.0;
            n += 1.0;
        }
    }
    if n < 100.0 {
        return 0.0;
    }
    let mean = n / rows.len() as f64;
    rows.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / rows.len() as f64 / (mean * mean).max(1e-9)
}

/// Skew angle (degrees) by maximising the variance of row projections, ±max_deg.
pub fn skew_angle(img: &RgbImage, max_deg: f32) -> f32 {
    let g = imageops::grayscale(img);
    let s = (1000.0 / g.width().max(g.height()) as f32).min(1.0);
    let g: GrayImage = imageops::resize(&g, ((g.width() as f32 * s) as u32).max(1), ((g.height() as f32 * s) as u32).max(1), imageops::FilterType::Triangle);
    let thr = otsu(&g);
    let black: Vec<(f32, f32)> = g.enumerate_pixels().filter(|(_, _, p)| p.0[0] < thr).map(|(x, y, _)| (x as f32, y as f32)).collect();
    if black.len() < 200 {
        return 0.0;
    }
    let h = g.height() as usize;
    let score = |deg: f32| -> f64 {
        let t = deg.to_radians().tan();
        let pad = (g.width() as f32 * t.abs()) as usize + 2;
        let mut rows = vec![0f64; h + 2 * pad];
        for (x, y) in &black {
            let yy = (y - x * t) as isize + pad as isize;
            if yy >= 0 && (yy as usize) < rows.len() {
                rows[yy as usize] += 1.0;
            }
        }
        let n = rows.len() as f64;
        let mean = rows.iter().sum::<f64>() / n;
        rows.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / n
    };
    let base = score(0.0);
    let mut best = (0.0f32, base);
    let mut a = -max_deg;
    while a <= max_deg + 1e-3 {
        let sc = score(a);
        if sc > best.1 {
            best = (a, sc);
        }
        a += 0.2;
    }
    // A best angle at the edge of the range or barely better than straight is no skew:
    // it happens on (nearly) empty pages and pictures.
    if best.0.abs() >= max_deg - 0.1 || best.1 < base * 1.05 {
        return 0.0;
    }
    best.0
}

pub fn otsu(g: &GrayImage) -> u8 {
    let mut hist = [0u64; 256];
    for p in g.pixels() {
        hist[p.0[0] as usize] += 1;
    }
    let total: u64 = hist.iter().sum();
    let sum: f64 = hist.iter().enumerate().map(|(i, h)| i as f64 * *h as f64).sum();
    let (mut sum_b, mut w_b, mut best, mut thr) = (0f64, 0u64, 0f64, 128u8);
    for (t, h) in hist.iter().enumerate() {
        w_b += h;
        if w_b == 0 {
            continue;
        }
        let w_f = total - w_b;
        if w_f == 0 {
            break;
        }
        sum_b += t as f64 * *h as f64;
        let (m_b, m_f) = (sum_b / w_b as f64, (sum - sum_b) / w_f as f64);
        let between = w_b as f64 * w_f as f64 * (m_b - m_f).powi(2);
        if between > best {
            best = between;
            thr = t as u8;
        }
    }
    thr
}

/// Scanner noise on the paper: mean difference between light pixels and their 3×3
/// median, on a 1000 px copy. Clean scans stay below ~3, noisy ones go well above 6.
pub fn noise_level(img: &RgbImage) -> f32 {
    let g = imageops::grayscale(img);
    let s = (1000.0 / g.width().max(g.height()) as f32).min(1.0);
    let g: GrayImage = imageops::resize(&g, ((g.width() as f32 * s) as u32).max(3), ((g.height() as f32 * s) as u32).max(3), imageops::FilterType::Nearest);
    let (w, h) = g.dimensions();
    let (mut sum, mut n) = (0f64, 0f64);
    for y in (1..h - 1).step_by(2) {
        for x in (1..w - 1).step_by(2) {
            let v = g.get_pixel(x, y).0[0];
            if v < 150 {
                continue;
            }
            let mut nb = [0u8; 9];
            let mut k = 0;
            for dy in 0..3 {
                for dx in 0..3 {
                    nb[k] = g.get_pixel(x + dx - 1, y + dy - 1).0[0];
                    k += 1;
                }
            }
            nb.sort_unstable();
            sum += (v as f64 - nb[4] as f64).abs();
            n += 1.0;
        }
    }
    if n == 0.0 { 0.0 } else { (sum / n) as f32 }
}

/// Stretch levels so the paper becomes white (95th percentile → 255). With `keep_colour` paper
/// in a strong colour keeps it. For reading it had better go, as it takes the grain with it.
pub fn whiten_background(img: &mut RgbImage, keep_colour: bool) {
    let (plain, coloured) = white_point(img);
    let wp = if keep_colour { coloured } else { plain };
    for p in img.pixels_mut() {
        for k in 0..3 {
            p.0[k] = ((p.0[k] as u32 * 255) / wp).min(255) as u8;
        }
    }
}

/// Paper in a strong colour, such as orange. White print on a dark red ground is none.
pub fn coloured_paper(img: &RgbImage) -> bool {
    let (plain, coloured) = white_point(img);
    plain >= 140 && coloured > plain + 8
}

/// The brightness of the paper, and what it counts as when its colour is to stay.
fn white_point(img: &RgbImage) -> (u32, u32) {
    let g = imageops::grayscale(img);
    let mut hist = [0u64; 256];
    for p in g.pixels() {
        hist[p.0[0] as usize] += 1;
    }
    let total: u64 = hist.iter().sum();
    let mut acc = 0;
    let mut wp = 255u32;
    for (i, h) in hist.iter().enumerate() {
        acc += h;
        if acc as f64 >= total as f64 * 0.95 {
            wp = i as u32;
            break;
        }
    }
    let coloured = crate::cleanup::paper_level(wp as u8, crate::cleanup::mean_colour(wp as u8, img.pixels().zip(g.as_raw().iter().copied()))).round() as u32;
    (wp.max(64), coloured.max(64))
}

/// 3×3 median filter (reduces scanner/ISO noise).
pub fn median3(img: &RgbImage) -> RgbImage {
    let (w, h) = img.dimensions();
    let mut out = img.clone();
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let mut px = [0u8; 3];
            for k in 0..3 {
                let mut v = [0u8; 9];
                let mut n = 0;
                for dy in 0..3 {
                    for dx in 0..3 {
                        v[n] = img.get_pixel(x + dx - 1, y + dy - 1).0[k];
                        n += 1;
                    }
                }
                v.sort_unstable();
                px[k] = v[4];
            }
            out.put_pixel(x, y, Rgb(px));
        }
    }
    out
}

pub fn is_grayish(img: &RgbImage) -> bool {
    let small = imageops::thumbnail(img, 200, 200);
    small.pixels().all(|p| {
        let [r, g, b] = p.0;
        r.abs_diff(g) < 24 && g.abs_diff(b) < 24 && r.abs_diff(b) < 24
    })
}

/// Black print on white and nothing else. Pencil, faint print and pale stamps do not count
/// as black and white, they would disappear.
pub fn is_bilevel(img: &RgbImage) -> bool {
    let small = imageops::thumbnail(img, 300, 300);
    let n = small.pixels().filter(|p| p.0[0] > 30 && p.0[0] < 225).count();
    if n * 100 >= small.pixels().len() || !is_grayish(img) {
        return false;
    }
    let g = imageops::grayscale(img);
    let (w, h, g) = (img.width() as usize, img.height() as usize, g.as_raw());
    // Grey that is not the rim of something dark.
    let faint = |x: usize, y: usize| {
        (128..215).contains(&g[y * w + x])
            && (y.saturating_sub(2)..(y + 3).min(h)).all(|y| g[y * w + x.saturating_sub(2)..y * w + (x + 3).min(w)].iter().all(|v| *v > 127))
    };
    let limit = g.len() / 10_000;
    (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|(x, y)| faint(*x, *y)).take(limit + 1).count() <= limit
}

#[test]
fn faint_print_is_not_black_and_white() {
    let mut page = RgbImage::from_pixel(1200, 1700, Rgb([255; 3]));
    (100..1100).for_each(|x| (200..206).for_each(|y| page.put_pixel(x, y, Rgb([10; 3]))));
    assert!(is_bilevel(&page));
    // A short note in pencil.
    (300..420).for_each(|x| (400..404).for_each(|y| page.put_pixel(x, y + x % 30, Rgb([150; 3]))));
    assert!(!is_bilevel(&page));
}

#[test]
fn separate_overlapping_rows() {
    let a = Boxf {
        x0: 10.,
        x1: 80.,
        y0: 3.,
        y1: 21.,
    };
    let side = Boxf {
        x0: 0.,
        x1: 8.,
        y0: 0.,
        y1: 80.,
    };
    let below = Boxf {
        x0: 11.,
        x1: 76.,
        y0: 11.,
        y1: 29.,
    };
    let same = Boxf {
        x0: 82.,
        x1: 112.,
        y0: 4.,
        y1: 22.,
    };
    assert!(!row_compatible(&[side], &a));
    assert!(!row_compatible(&[a], &below));
    assert!(row_compatible(&[a], &same));
}
