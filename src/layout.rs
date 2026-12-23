//! Document analysis on recognised pages (own code): headers and footers,
//! footnotes, numbered/bulleted lists, table-of-contents entries, barcodes,
//! blank pages, and the text that the text formats are built from.

use crate::ocr::{Line, LineRole, PageText, Word};
use image::{imageops, RgbImage};

fn median_height(p: &PageText) -> f32 {
    let mut h: Vec<f32> = p.lines.iter().map(|l| l.height()).collect();
    h.sort_by(|a, b| a.partial_cmp(b).unwrap());
    h.get(h.len() / 2).copied().unwrap_or(20.0).max(1.0)
}

/// "1.", "12)", "(3)", "a)", "b.", "•", "-", "–", "▪", "*" followed by text.
pub fn is_list_start(t: &str) -> bool {
    let t = t.trim_start();
    let mut ch = t.chars();
    let Some(c0) = ch.next() else { return false };
    if "•·▪◦‣–-*".contains(c0) {
        return t.chars().nth(1).map(|c| c == ' ').unwrap_or(false) && t.chars().count() > 2;
    }
    let first_word: String = t.split_whitespace().next().unwrap_or("").to_string();
    if first_word.len() > 5 || t.split_whitespace().count() < 2 {
        return false;
    }
    let core = first_word.trim_start_matches('(');
    // Split off the last character (by character, not by byte: "■" is three bytes).
    let Some(last) = core.chars().last() else { return false };
    let (body, end) = (&core[..core.len() - last.len_utf8()], last);
    if !(end == '.' || end == ')') || body.is_empty() {
        return false;
    }
    body.chars().all(|c| c.is_ascii_digit()) || (body.chars().count() == 1 && body.chars().all(|c| c.is_ascii_lowercase()))
}

fn ends_with_page_number(t: &str) -> bool {
    let last = t.split_whitespace().last().unwrap_or("");
    !last.is_empty() && last.len() <= 4 && last.chars().all(|c| c.is_ascii_digit() || "ivxlcIVXLC".contains(c))
}

fn looks_like_page_number(t: &str) -> bool {
    let t = t.trim().to_lowercase();
    let t = t.trim_start_matches("seite").trim_start_matches("page").trim();
    !t.is_empty() && t.len() <= 12 && t.chars().all(|c| c.is_ascii_digit() || " /-–von".contains(c))
}

fn norm(t: &str) -> String {
    t.chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase()
}

/// Mark the role of every line on all pages of a document.
pub fn analyze(pages: &mut [PageText]) {
    // Header/footer candidates that repeat on several pages.
    let mut repeats: Vec<String> = Vec::new();
    if pages.len() > 1 {
        let mut seen: Vec<(String, usize)> = Vec::new();
        for p in pages.iter() {
            let h = p.height as f32;
            for l in p.lines.iter().filter(|l| l.y1 < h * 0.12 || l.y0 > h * 0.88) {
                let k = norm(&l.text());
                if k.len() < 3 {
                    continue;
                }
                match seen.iter_mut().find(|(s, _)| *s == k) {
                    Some(e) => e.1 += 1,
                    None => seen.push((k, 1)),
                }
            }
        }
        repeats = seen.into_iter().filter(|(_, n)| *n >= 2).map(|(s, _)| s).collect();
    }
    for p in pages.iter_mut() {
        let h = p.height as f32;
        let m = median_height(p);
        let n = p.lines.len();
        for i in 0..n {
            let t = p.lines[i].text();
            let l = &p.lines[i];
            if l.vertical != 0 || l.role == LineRole::Barcode || l.role == LineRole::Table {
                continue;
            }
            let top = l.y1 < h * 0.07 || (l.y1 < h * 0.12 && repeats.contains(&norm(&t)));
            let bottom = l.y0 > h * 0.93 || (l.y0 > h * 0.88 && (repeats.contains(&norm(&t)) || looks_like_page_number(&t)));
            if top {
                p.lines[i].role = LineRole::Header;
                continue;
            }
            if bottom {
                p.lines[i].role = LineRole::Footer;
                continue;
            }
            if is_list_start(&t) {
                p.lines[i].role = LineRole::ListItem;
            }
        }
        // Several lines that end in a page number after dot leaders or a wide gap.
        let cand: Vec<usize> = (0..n)
            .filter(|&i| {
                let l = &p.lines[i];
                let t = l.text();
                if !ends_with_page_number(&t) || l.words.len() < 2 {
                    return false;
                }
                let last = &l.words[l.words.len() - 1];
                let prev = &l.words[l.words.len() - 2];
                t.contains("....") || t.contains(". . .") || last.x0 - prev.x1 > m * 4.0
            })
            .collect();
        if cand.len() >= 3 {
            for i in cand {
                p.lines[i].role = LineRole::Toc;
            }
        }
        // Below a clear gap in the lower third: smaller lines starting with a mark.
        let mut started = false;
        for i in 1..n {
            let (prev_y1, l) = (p.lines[i - 1].y1, &p.lines[i]);
            if l.role == LineRole::Footer || l.role == LineRole::Header {
                continue;
            }
            if !started {
                let t = l.text();
                let mark = t.chars().next().map(|c| c.is_ascii_digit() || "¹²³⁴⁵⁶⁷⁸⁹*†‡".contains(c)).unwrap_or(false);
                if l.y0 > h * 0.6 && l.y0 - prev_y1 > m * 1.5 && l.height() < m * 0.95 && mark {
                    started = true;
                }
            }
            if started {
                p.lines[i].role = LineRole::Footnote;
            }
        }
    }
}

/// Tables are looked for after headers, footers and footnotes are known.
pub fn analyze_tables(pages: &mut [PageText]) {
    for p in pages.iter_mut() {
        detect_tables(p);
    }
}

/// Text of one page for the text formats. Lists, contents entries and footnotes keep
/// their own paragraphs; headers/footers are left out unless kept.
pub fn page_text(p: &PageText, keep_headers_footers: bool) -> String {
    let m = median_height(p);
    let mut out = String::new();
    let emitted = std::cell::RefCell::new(vec![false; p.tables.len()]);
    let body = |roles: &[LineRole], out: &mut String| {
        let mut prev: Option<&Line> = None;
        for l in p.lines.iter().filter(|l| roles.contains(&l.role)) {
            // The whole table is written where its first line is.
            let table = p.tables.iter().position(|t| l.y0 >= t.y0 - 1.0 && l.y1 <= t.y1 + 1.0);
            if let (LineRole::Table, Some(k)) = (l.role, table) {
                if !emitted.borrow()[k] {
                    emitted.borrow_mut()[k] = true;
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    for row in &p.tables[k].rows {
                        out.push(TABLE_ROW);
                        out.push_str(&row.join(&CELL.to_string()));
                        out.push('\n');
                    }
                    out.push('\n');
                }
                prev = None;
                continue;
            }
            if let Some(pr) = prev {
                let own = matches!(l.role, LineRole::ListItem | LineRole::Toc | LineRole::Barcode)
                    || matches!(pr.role, LineRole::Toc | LineRole::Barcode);
                if l.y0 - pr.y1 > m * 1.2 || own {
                    out.push('\n');
                }
            }
            if l.role == LineRole::Toc && l.words.len() >= 2 {
                // Title, tab, page number.
                let (title, num) = l.words.split_at(l.words.len() - 1);
                let t: String = title.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
                out.push_str(t.trim_end_matches(['.', ' ']));
                out.push('\t');
                out.push_str(&num[0].text);
            } else {
                out.push_str(&styled_text(l));
            }
            out.push('\n');
            prev = Some(l);
        }
    };
    if keep_headers_footers {
        body(&[LineRole::Header], &mut out);
        if !out.is_empty() {
            out.push('\n');
        }
    }
    body(&[LineRole::Body, LineRole::ListItem, LineRole::Toc, LineRole::Barcode, LineRole::Table], &mut out);
    let mut notes = String::new();
    body(&[LineRole::Footnote], &mut notes);
    if !notes.is_empty() {
        out.push('\n');
        out.push_str(&notes);
    }
    if keep_headers_footers {
        let mut foot = String::new();
        body(&[LineRole::Footer], &mut foot);
        if !foot.is_empty() {
            out.push('\n');
            out.push_str(&foot);
        }
    }
    out
}

/// Marks inside the text handed to the writers (export.rs): a table row starts with
/// TABLE_ROW and has its cells separated by CELL; bold text sits between BOLD_ON/BOLD_OFF.
pub const TABLE_ROW: char = '\u{1}';
pub const CELL: char = '\u{1f}';
pub const BOLD_ON: char = '\u{2}';
pub const BOLD_OFF: char = '\u{3}';

/// Line text with bold runs marked.
fn styled_text(l: &Line) -> String {
    let mut s = String::new();
    let mut in_bold = false;
    for (i, w) in l.words.iter().enumerate() {
        if w.bold && !in_bold {
            if i > 0 {
                s.push(' ');
            }
            s.push(BOLD_ON);
            in_bold = true;
        } else if !w.bold && in_bold {
            s.push(BOLD_OFF);
            s.push(' ');
            in_bold = false;
        } else if i > 0 {
            s.push(' ');
        }
        s.push_str(&w.text);
    }
    if in_bold {
        s.push(BOLD_OFF);
    }
    s
}

// ------------------------------------------------------------------ tables

/// Find tables: runs of at least three lines that have wide gaps between words
/// ("tabular" lines), with columns where no word of those lines lies. Cells must be
/// short or numeric, so that two-column running text is not taken for a table.
pub fn detect_tables(p: &mut PageText) {
    let m = median_height(p);
    let gap_min = m * 1.2;
    let n = p.lines.len();
    // Headers, footers and footnotes are not part of tables.
    let free: Vec<bool> = p.lines.iter().map(|l| l.vertical == 0 && matches!(l.role, LineRole::Body | LineRole::ListItem)).collect();
    let tabular: Vec<bool> = p
        .lines
        .iter()
        .zip(&free)
        .map(|(l, f)| *f && l.words.windows(2).any(|w| w[1].x0 - w[0].x1 > gap_min))
        .collect();
    let mut i = 0;
    while i < n {
        if !tabular[i] {
            i += 1;
            continue;
        }
        // Extend the run; allow single non-tabular lines (multi-line cells) in between.
        let mut j = i + 1;
        while j < n {
            let gap = p.lines[j].y0 - p.lines[j - 1].y1;
            if gap > m * 2.2 {
                break;
            }
            if tabular[j] || (free[j] && j + 1 < n && tabular[j + 1] && p.lines[j + 1].y0 - p.lines[j].y1 < m * 2.2) {
                j += 1;
            } else {
                break;
            }
        }
        if j - i >= 3 {
            if let Some((t, n)) = build_table(p, i, j, gap_min) {
                // What follows the last row of the table stays an ordinary line.
                for l in &mut p.lines[i..i + n] {
                    l.role = LineRole::Table;
                }
                p.tables.push(t);
            }
        }
        i = j.max(i + 1);
    }
}

/// One cell candidate: words of a line not separated by a wide gap.
struct Seg {
    x0: f32,
    x1: f32,
    text: String,
    numeric: bool,
}

fn is_numeric(t: &str) -> bool {
    let alnum = t.chars().filter(|c| c.is_alphanumeric()).count().max(1);
    t.chars().filter(|c| c.is_ascii_digit()).count() * 2 >= alnum
}

fn segments(l: &Line, gap_min: f32) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    for (i, w) in l.words.iter().enumerate() {
        let new = i == 0 || w.x0 - l.words[i - 1].x1 > gap_min;
        if new {
            out.push(Seg { x0: w.x0, x1: w.x1, text: w.text.clone(), numeric: false });
        } else if let Some(sg) = out.last_mut() {
            sg.x1 = w.x1;
            sg.text.push(' ');
            sg.text.push_str(&w.text);
        }
    }
    for sg in out.iter_mut() {
        sg.numeric = is_numeric(&sg.text);
    }
    out
}

/// Columns from alignment: text cells line up on their left edge, numbers on their right
/// edge. A column is an edge position shared by enough rows. Also returns how many of the
/// lines belong to the table.
fn build_table(p: &PageText, a: usize, b: usize, gap_min: f32) -> Option<(crate::ocr::Table, usize)> {
    let lines = &p.lines[a..b];
    let m = median_height(p);
    let tol = m * 1.2;
    // Cells are cut at smaller gaps than the ones that make a line tabular.
    let cut = (m * 0.7).max(gap_min * 0.55);
    let segs: Vec<Vec<Seg>> = lines.iter().map(|l| segments(l, cut)).collect();
    let n_rows = segs.iter().filter(|s| s.len() >= 2).count();
    if n_rows < 2 {
        return None;
    }
    // Collect anchors and cluster them.
    let mut anchors: Vec<(f32, bool)> = Vec::new(); // (x, right-aligned)
    for row in segs.iter().filter(|s| s.len() >= 2) {
        for sg in row {
            anchors.push(if sg.numeric { (sg.x1, true) } else { (sg.x0, false) });
        }
    }
    let mut cols: Vec<(f32, bool, usize)> = Vec::new(); // (position, right, support)
    for right in [false, true] {
        let mut xs: Vec<f32> = anchors.iter().filter(|a| a.1 == right).map(|a| a.0).collect();
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut i = 0;
        while i < xs.len() {
            let mut j = i + 1;
            while j < xs.len() && xs[j] - xs[j - 1] <= tol {
                j += 1;
            }
            let support = j - i;
            let mean = xs[i..j].iter().sum::<f32>() / support as f32;
            if support >= 2 {
                cols.push((mean, right, support));
            }
            i = j;
        }
    }
    if cols.len() < 2 {
        return None;
    }
    // Order columns by where their cells sit (right-aligned columns: left of their edge).
    cols.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let ncol = cols.len();
    let col_for = |sg: &Seg| -> usize {
        let mut best = (0usize, f32::MAX);
        for (k, (x, right, _)) in cols.iter().enumerate() {
            let d = if *right { (sg.x1 - x).abs() } else { (sg.x0 - x).abs() };
            // A cell may also simply lie inside a column's span.
            let d = if *right && sg.x1 <= *x + tol && sg.x0 >= x - (sg.x1 - sg.x0) - tol { d.min(tol * 0.5) } else { d };
            if d < best.1 {
                best = (k, d);
            }
        }
        best.0
    };
    let mut rows: Vec<Vec<String>> = Vec::new();
    // The line each row starts with.
    let mut starts: Vec<usize> = Vec::new();
    let (mut cells, mut cell_words, mut numeric, mut multi) = (0usize, 0usize, 0usize, 0usize);
    let mut prev_y1 = f32::MIN;
    for (n, (l, row_segs)) in lines.iter().zip(&segs).enumerate() {
        let mut row = vec![String::new(); ncol];
        for sg in row_segs {
            let c = col_for(sg);
            if !row[c].is_empty() {
                row[c].push(' ');
            }
            row[c].push_str(&sg.text);
        }
        let filled = row.iter().filter(|c| !c.is_empty()).count();
        if filled == 1 && !rows.is_empty() && l.y0 - prev_y1 < m * 0.6 {
            let c = row.iter().position(|c| !c.is_empty()).unwrap();
            let last = rows.last_mut().unwrap();
            if !last[c].is_empty() {
                last[c].push(' ');
            }
            last[c].push_str(&row[c]);
        } else {
            if filled >= 2 {
                multi += 1;
            }
            for c in row.iter().filter(|c| !c.is_empty()) {
                cells += 1;
                cell_words += c.split_whitespace().count();
                if is_numeric(c) {
                    numeric += 1;
                }
            }
            rows.push(row);
            starts.push(n);
        }
        prev_y1 = l.y1;
    }
    // Neighbouring columns that are never filled in the same row are one column
    // (a left-aligned heading above right-aligned numbers).
    let mut c = 0;
    while c + 1 < rows.first().map(|r| r.len()).unwrap_or(0) {
        let clash = rows.iter().any(|r| !r[c].is_empty() && !r[c + 1].is_empty());
        let both_used = rows.iter().any(|r| !r[c].is_empty()) && rows.iter().any(|r| !r[c + 1].is_empty());
        if !clash && both_used {
            for r in rows.iter_mut() {
                let right = r.remove(c + 1);
                if r[c].is_empty() {
                    r[c] = right;
                }
            }
        } else {
            c += 1;
        }
    }
    let ncol = rows.first().map(|r| r.len()).unwrap_or(0);
    // Trailing rows with a single long cell (a sentence below the table) do not belong to it.
    while rows.len() > 2 && rows.last().map(|r| r.iter().filter(|c| !c.is_empty()).count() <= 1 || r.iter().any(|c| c.split_whitespace().count() > 6)).unwrap_or(false) {
        rows.pop();
    }
    let avg_words = cell_words as f32 / cells.max(1) as f32;
    if rows.len() < 2 || (multi as f32) < rows.len() as f32 * 0.6 || (avg_words > 4.0 && numeric * 10 < cells * 3) {
        return None;
    }
    let used_cols = (0..ncol).filter(|c| rows.iter().any(|r| !r[*c].is_empty())).count();
    if used_cols < 3 && numeric * 10 < cells * 3 {
        return None;
    }
    let keep: Vec<usize> = (0..ncol).filter(|c| rows.iter().any(|r| !r[*c].is_empty())).collect();
    let covered = starts.get(rows.len()).copied().unwrap_or(lines.len());
    let rows: Vec<Vec<String>> = rows.into_iter().map(|r| keep.iter().map(|c| r[*c].clone()).collect()).collect();
    let y1 = lines[..covered].iter().map(|l| l.y1).fold(0.0, f32::max);
    Some((crate::ocr::Table { y0: lines[0].y0, y1, rows }, covered))
}

// ------------------------------------------------------------------ font style

/// Mark bold words: ink per area of a word, compared with the page's usual words.
pub fn detect_bold(img: &RgbImage, p: &mut PageText) {
    let g = imageops::grayscale(img);
    let thr = crate::ocr::otsu(&g);
    let (w, h) = g.dimensions();
    // Mean horizontal stroke width (length of dark runs) relative to the word height:
    // bold type has thicker strokes at the same size.
    let mut sw: Vec<(usize, usize, f32)> = Vec::new();
    for (li, l) in p.lines.iter().enumerate() {
        for (wi, wd) in l.words.iter().enumerate() {
            let letters = wd.text.chars().filter(|c| c.is_alphabetic()).count();
            if letters < 3 || letters * 10 < wd.text.chars().count() * 7 {
                continue;
            }
            let bh = wd.y1 - wd.y0;
            let (x0, x1) = (wd.x0.max(0.0) as u32, (wd.x1 as u32).min(w));
            let (y0, y1) = ((wd.y0 + bh * 0.25).max(0.0) as u32, ((wd.y1 - bh * 0.25) as u32).min(h));
            if x1 <= x0 + 4 || y1 <= y0 + 2 {
                continue;
            }
            let (mut runs, mut dark) = (0u32, 0u32);
            for y in y0..y1 {
                let mut inside = false;
                for x in x0..x1 {
                    let d = g.get_pixel(x, y).0[0] < thr;
                    if d {
                        dark += 1;
                        if !inside {
                            runs += 1;
                        }
                    }
                    inside = d;
                }
            }
            if runs < 5 {
                continue;
            }
            sw.push((li, wi, dark as f32 / runs as f32 / bh.max(1.0)));
        }
    }
    if sw.len() < 10 {
        return;
    }
    let mut sorted: Vec<f32> = sw.iter().map(|d| d.2).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = sorted[sorted.len() / 2];
    if median <= 0.0 {
        return;
    }
    for (li, wi, d) in sw {
        if d > median * 1.5 {
            p.lines[li].words[wi].bold = true;
        }
    }
    // Words between two bold words of a line are bold too (numbers, short words).
    for l in p.lines.iter_mut() {
        let n = l.words.len();
        for i in 1..n.saturating_sub(1) {
            if !l.words[i].bold && l.words[i - 1].bold && l.words[i + 1].bold {
                l.words[i].bold = true;
            }
        }
    }
}

// ------------------------------------------------------------------ barcodes

pub struct Barcode {
    pub format: String,
    /// Readable text (not binary data).
    pub printable: bool,
    pub text: String,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// Find all barcodes and QR codes on a page.
pub fn find_barcodes(img: &RgbImage) -> Vec<Barcode> {
    let g = imageops::grayscale(img);
    let (w, h) = g.dimensions();
    let res = rxing::helpers::detect_multiple_in_luma(g.into_raw(), w, h).unwrap_or_default();
    let mut out: Vec<Barcode> = Vec::new();
    for r in res {
        let pts = r.getPoints();
        if pts.is_empty() {
            continue;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, 0f32, 0f32);
        for p in pts {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        // 1-D codes report only a scan line: give them some height.
        if y1 - y0 < 10.0 {
            y0 -= 25.0;
            y1 += 25.0;
        }
        let text = r.getText().to_string();
        let format = format!("{:?}", r.getBarcodeFormat());
        // Short US product codes are found by mistake in printed text lines; skip them.
        if format == "UPC_E" || (format == "ITF" && text.len() < 10) || text.trim().is_empty() {
            continue;
        }
        if out.iter().any(|b| b.text == text) {
            continue;
        }
        let odd = text.chars().filter(|c| c.is_control() || (*c as u32 > 0x7e && !c.is_alphanumeric() && !"€§°".contains(*c))).count();
        let printable = odd * 10 <= text.chars().count();
        out.push(Barcode { format, printable, text, x0: x0.max(0.0), y0: y0.max(0.0), x1, y1 });
    }
    out
}

/// Replace recognised "text" that is really a barcode by the decoded value.
pub fn apply_barcodes(p: &mut PageText, codes: &[Barcode]) {
    for b in codes {
        let (pad_x, pad_y) = ((b.x1 - b.x0) * 0.1 + 5.0, (b.y1 - b.y0) * 0.1 + 5.0);
        // Word by word: there may be print on both sides of the code.
        p.lines.retain_mut(|l| {
            let n = l.words.len();
            l.words.retain(|w| {
                let (cx, cy) = ((w.x0 + w.x1) / 2.0, (w.y0 + w.y1) / 2.0);
                !(cx > b.x0 - pad_x && cx < b.x1 + pad_x && cy > b.y0 - pad_y && cy < b.y1 + pad_y)
            });
            if l.words.len() < n {
                l.x0 = l.words.iter().map(|w| w.x0).fold(f32::MAX, f32::min);
                l.x1 = l.words.iter().map(|w| w.x1).fold(0.0, f32::max);
            }
            !l.words.is_empty()
        });
        if b.printable {
            let word = Word { text: b.text.clone(), x0: b.x0, y0: b.y0, x1: b.x1, y1: b.y1, conf: 1.0, bold: false, check_number: false, foreign: false, evidence: Vec::new() };
            p.lines.push(Line { words: vec![word], x0: b.x0, y0: b.y0, x1: b.x1, y1: b.y1, role: LineRole::Barcode, vertical: 0 });
        }
    }
    p.lines.sort_by(|a, b| a.y0.partial_cmp(&b.y0).unwrap());
}

// ------------------------------------------------------------------ blank pages

/// A page reduced to its marks: true where it is darker than its paper by more than
/// `contrast`. A 4 % margin and small specks are left out. None: a dark page.
fn marks(img: &RgbImage, contrast: usize) -> Option<(Vec<bool>, usize)> {
    let small = imageops::thumbnail(&imageops::grayscale(img), 800, 800);
    let (w, h) = small.dimensions();
    let (mx, my) = (w * 4 / 100, h * 4 / 100);
    let mut hist = [0u32; 256];
    for y in my..h - my {
        for x in mx..w - mx {
            hist[small.get_pixel(x, y).0[0] as usize] += 1;
        }
    }
    let total: u32 = hist.iter().sum();
    if total == 0 {
        return Some((vec![], 1));
    }
    let mut acc = 0;
    let mut paper = 255usize;
    for (v, c) in hist.iter().enumerate() {
        acc += c;
        if acc as f32 >= total as f32 * 0.9 {
            paper = v;
            break;
        }
    }
    if paper < 128 {
        return None;
    }
    let map = (my..h - my).flat_map(|y| (mx..w - mx).map(move |x| (x, y))).map(|(x, y)| (small.get_pixel(x, y).0[0] as usize) < paper - contrast);
    Some((map.collect(), (w - 2 * mx) as usize))
}

fn share(marks: &[bool]) -> f32 {
    marks.iter().filter(|m| **m).count() as f32 / marks.len().max(1) as f32
}

/// Share of "ink" on a page. A dark page (a black cover, a slide) is all ink.
pub fn ink_ratio(img: &RgbImage) -> f32 {
    marks(img, 70).map_or(1.0, |(m, _)| share(&m))
}

/// Nothing at all on the page, not even something faint: there is no need to read it.
pub fn is_empty(img: &RgbImage) -> bool {
    marks(img, 40).is_some_and(|(m, _)| share(&m) < 0.0002)
}

/// Whether a page on which no text was found can go. Dirt, punch holes and fold lines are
/// small or thin; a signature, a stamp or a drawing extends in both directions.
pub fn is_blank(img: &RgbImage) -> bool {
    let Some((mut m, w)) = marks(img, 40) else { return false };
    if ink_ratio(img) >= 0.003 {
        return false;
    }
    // 8 mm on an A4 page.
    let side = 21;
    let mut stack = Vec::new();
    for start in 0..m.len() {
        if !std::mem::take(&mut m[start]) {
            continue;
        }
        stack.push(start);
        let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0, usize::MAX, 0);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
            for ny in y.saturating_sub(1)..=y + 1 {
                for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    if m.get_mut(ny * w + nx).is_some_and(std::mem::take) {
                        stack.push(ny * w + nx);
                    }
                }
            }
        }
        if x1 - x0 >= side && y1 - y0 >= side {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lists() {
        assert!(is_list_start("1. Erster Punkt"));
        assert!(is_list_start("b) zweiter"));
        assert!(is_list_start("• Punkt"));
        assert!(!is_list_start("2026 war ein Jahr"));
        assert!(!is_list_start("Rechnung Nr. 5"));
        assert!(!is_list_start("Ab■ Text"));
        assert!(!is_list_start("■ Text"));
    }

    fn line(y: f32, words: &[(f32, &str)]) -> Line {
        let words: Vec<Word> = words
            .iter()
            .map(|(x, t)| Word { text: t.to_string(), x0: *x, x1: x + 9.0 * t.len() as f32, y0: y, y1: y + 20.0, conf: 0.99, ..Default::default() })
            .collect();
        let (x0, x1) = (words[0].x0, words.last().unwrap().x1);
        Line { words, x0, x1, y0: y, y1: y + 20.0, ..Default::default() }
    }

    #[test]
    fn a_long_line_below_a_table_is_not_lost() {
        let mut x = 50.0;
        let mut sum: Vec<(f32, &str)> = Vec::new();
        for w in ["Total", "of", "this", "invoice", "with", "sales", "tax", "included"] {
            sum.push((x, w));
            x += 9.0 * w.len() as f32 + 8.0;
        }
        sum.push((900.0, "350,00"));
        let mut p = PageText {
            lines: vec![
                line(100.0, &[(50.0, "Item"), (500.0, "Pieces"), (900.0, "Price")]),
                line(130.0, &[(50.0, "Chair"), (500.0, "2"), (900.0, "150,00")]),
                line(160.0, &[(50.0, "Table"), (500.0, "1"), (900.0, "200,00")]),
                line(190.0, &sum),
            ],
            ..Default::default()
        };
        detect_tables(&mut p);
        assert_eq!(p.tables.len(), 1);
        let text = page_text(&p, true);
        assert!(text.contains("Chair\u{1f}2\u{1f}150,00"), "{text:?}");
        assert!(text.contains("tax included 350,00"), "{text:?}");
    }

    #[test]
    fn print_beside_a_barcode_stays() {
        let mut p = PageText { lines: vec![line(100.0, &[(50.0, "Account"), (400.0, "l|l|"), (700.0, "Amount")])], ..Default::default() };
        let code = Barcode { format: "QR_CODE".into(), printable: true, text: "CODE".into(), x0: 350.0, y0: 40.0, x1: 500.0, y1: 190.0 };
        apply_barcodes(&mut p, &[code]);
        let words: Vec<&str> = p.lines.iter().flat_map(|l| &l.words).map(|w| w.text.as_str()).collect();
        assert_eq!(words, ["CODE", "Account", "Amount"]);
    }

    #[test]
    fn blank() {
        let white = RgbImage::from_pixel(400, 560, image::Rgb([245, 245, 245]));
        assert!(is_empty(&white) && is_blank(&white));
        assert!(!is_blank(&RgbImage::from_pixel(400, 560, image::Rgb([20, 25, 40]))), "a dark cover");
        let line = |marks: &[(f32, f32, f32, f32)]| {
            let mut page = RgbImage::from_pixel(1240, 1754, image::Rgb([250; 3]));
            for (x0, y0, x1, y1) in marks {
                for i in 0..2000 {
                    let t = i as f32 / 2000.0;
                    let (x, y) = ((x0 + (x1 - x0) * t) as u32, (y0 + (y1 - y0) * t) as u32);
                    (0..9).for_each(|k| page.put_pixel(x + k % 3, y + k / 3, image::Rgb([40, 40, 90])));
                }
            }
            page
        };
        let signature = line(&[(700., 1300., 760., 1220.), (760., 1220., 800., 1310.), (800., 1310., 1000., 1270.)]);
        assert!(!is_empty(&signature) && !is_blank(&signature), "only a signature");
        let fold = line(&[(60., 880., 1180., 890.), (300., 300., 306., 304.)]);
        assert!(!is_empty(&fold) && is_blank(&fold), "a fold line and a speck");
        let mut text = white.clone();
        for y in (60..500).step_by(20) {
            for x in 40..360 {
                for d in 0..4 {
                    text.put_pixel(x, y + d, image::Rgb([20, 20, 20]));
                }
            }
        }
        assert!(ink_ratio(&text) > 0.003 && !is_blank(&text));
    }
}
