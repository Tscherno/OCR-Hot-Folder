//! Resolve competing readings after language selection, without another model run.
use super::{amount, overlap};
use crate::dict::Dictionary;
use crate::ocr::{edit_distance, Line, PageText, Word};
use image::RgbImage;

#[derive(Clone, Debug)]
pub struct Reading {
    text: String,
    raw: usize,
    ink: usize,
    confidence: f32,
}

pub(super) fn record(w: &mut Word, v: &Word, ink: bool) {
    if v.text.len() > 96 || v.conf < 0.72 || v.text == w.text {
        return;
    }
    if let Some(r) = w.evidence.iter_mut().find(|r| r.text == v.text) {
        r.raw += usize::from(!ink);
        r.ink += usize::from(ink);
        r.confidence = r.confidence.max(v.conf);
    } else {
        w.evidence.push(Reading {
            text: v.text.clone(),
            raw: usize::from(!ink),
            ink: usize::from(ink),
            confidence: v.conf,
        });
    }
}

pub fn record_readings(line: &mut Line, raw: &[Line], ink: &[Line]) {
    for w in &mut line.words {
        for (crops, filtered) in [(raw, false), (ink, true)] {
            for crop in crops {
                if let Some(v) = crop
                    .words
                    .iter()
                    .max_by(|a, b| overlap(w, a).total_cmp(&overlap(w, b)))
                {
                    if overlap(w, v) >= 0.53 {
                        record(w, v, filtered);
                    }
                }
            }
        }
    }
}

fn date(s: &str) -> bool {
    let parts: Vec<_> = s.split('.').collect();
    if parts.len() != 3
        || parts[0].len() != 2
        || parts[1].len() != 2
        || parts[2].len() != 4
        || !parts.iter().all(|v| v.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let day = parts[0].parse::<usize>().unwrap_or(0);
    let month = parts[1].parse::<usize>().unwrap_or(0);
    let year = parts[2].parse::<usize>().unwrap_or(0);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        0,
        31,
        28 + usize::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    (1800..=2199).contains(&year) && day > 0 && day <= days.get(month).copied().unwrap_or(0)
}

fn join_fragments(line: &mut Line, dict: Option<&Dictionary>) -> usize {
    let mut count = 0;
    let mut i = 0;
    while i + 1 < line.words.len() {
        let (a, b) = (&line.words[i], &line.words[i + 1]);
        let h = (a.y1 - a.y0).min(b.y1 - b.y0);
        let gap = b.x0 - a.x1;
        let same_row =
            h > 2. && gap >= -0.12 * h && gap <= 0.4 * h && (a.y1 - b.y1).abs() <= 0.2 * h;
        let joined = format!("{}{}", a.text, b.text);
        let calendar = a.text.ends_with('.') && b.text.len() == 4 && date(&joined);
        let word = dict.is_some_and(|d| {
            let n = joined.chars().count();
            (7..=22).contains(&n)
                && a.text.chars().count() >= 2
                && b.text.chars().count() >= 3
                && joined.chars().all(char::is_alphabetic)
                && joined.chars().skip(1).all(char::is_lowercase)
                && gap <= 0.19 * h
                && d.freq(&joined) >= 100
                && d.freq(&joined) >= 20 * d.freq(&b.text).clamp(1, 1_000_000)
                && (d.freq(&a.text) < 30 || d.freq(&b.text) < 30)
        });
        if same_row && (calendar || word) {
            let right = line.words.remove(i + 1);
            let left = &mut line.words[i];
            left.text = joined;
            left.x1 = right.x1;
            left.conf = left.conf.min(right.conf);
            left.check_number |= right.check_number;
            count += 1;
        }
        i += 1;
    }
    count
}

// An OCR alternative must preserve the prefix, punctuation and all numeric
// fields. Only allow a lone lookalike inside an otherwise ordinary word.
fn plausible(w: &Word, r: &Reading, d: &Dictionary, tax: bool, adjacent: bool) -> bool {
    let old = w.text.as_str();
    let new = r.text.as_str();
    if old == new || old.len() > 96 || old.contains(['@', '/', '_', '-']) {
        return false;
    }
    if tax
        && matches!(
            new.to_ascii_lowercase().as_str(),
            "netto" | "brutto" | "gesamt" | "total"
        )
        && r.raw > 0
        && r.confidence >= 0.88
        && old.chars().all(char::is_alphabetic)
        && edit_distance(
            &old.chars().collect::<Vec<_>>(),
            &new.chars().collect::<Vec<_>>(),
        ) == 1
    {
        return true;
    }
    // German -ung plurals can be absent from a frequency list. Only
    // consider an observed h/n variant whose singular is in the lexicon.
    if r.raw > 0
        && r.confidence >= 0.91
        && new.ends_with("ungen")
        && new.chars().count() >= 9
        && old.chars().count() == new.chars().count()
        && new.chars().all(char::is_alphabetic)
        && !d.contains(old)
        && d.contains(new.strip_suffix("en").unwrap())
        && !old
            .strip_suffix("en")
            .is_some_and(|singular| d.contains(singular))
        && old
            .chars()
            .zip(new.chars())
            .all(|(a, b)| a == b || matches!((a, b), ('n', 'h') | ('h', 'n')))
        && old.chars().zip(new.chars()).filter(|(a, b)| a != b).count() == 1
    {
        return true;
    }
    let (a, b) = match (old.rsplit_once('.'), new.rsplit_once('.')) {
        (Some((pre, a)), Some((pre2, b)))
            if pre == pre2
                && pre.ends_with(|c: char| c.is_ascii_uppercase())
                && pre.chars().any(|c| c.is_ascii_digit()) =>
        {
            (a, b)
        }
        (None, None) => (old, new),
        _ => return false,
    };
    let n = b.chars().count();
    if !(5..=30).contains(&n)
        || !b.chars().all(char::is_alphabetic)
        || !b.chars().skip(1).all(char::is_lowercase)
        || !a.chars().all(char::is_alphanumeric)
        || d.contains(a)
        || !d.contains(b)
    {
        return false;
    }
    let digits = a.chars().filter(char::is_ascii_digit).count();
    let wide = (w.x1 - w.x0) > 0.47 * (w.y1 - w.y0) * n as f32;
    if adjacent
        && digits >= 2
        && wide
        && w.conf < 0.76
        && a.chars().any(char::is_alphabetic)
        && a.chars().count().abs_diff(n) <= 1
        && r.ink >= 3
        && r.confidence >= 0.97
        && d.freq(b) >= 100
    {
        return true;
    }
    if r.raw == 0 && (r.ink < 2 || w.conf >= 0.8) {
        return false;
    }
    if digits == 1 && n >= 7 && a.chars().count() == n && r.confidence >= 0.85 {
        return a
            .chars()
            .zip(b.chars())
            .all(|(c, v)| c == v || matches!((c, v), ('1', 'l' | 'i' | 'I') | ('0', 'o' | 'O')));
    }
    digits == 0
        && n >= 5
        && r.confidence >= 0.90
        && d.freq(b) >= 50
        && edit_distance(
            &a.chars().collect::<Vec<_>>(),
            &b.chars().collect::<Vec<_>>(),
        ) == 1
}

// Column projections in a small word crop. Require an isolated mark so
// that specks on adjacent digits cannot extend the measured descender.
fn ink_columns(img: &RgbImage, w: &Word, numeric: bool) -> Vec<(u32, u32, u32, u32)> {
    let (x0, y0) = (w.x0 as u32, w.y0 as u32);
    let (x1, y1) = (
        (w.x1.ceil() as u32).min(img.width()),
        (w.y1.ceil() as u32).min(img.height()),
    );
    if x1 <= x0 || y1 <= y0 || x1 - x0 > 1200 || y1 - y0 > 240 {
        return vec![];
    }
    // Detector boxes may include the edge of a neighbouring row. Keep
    // the largest band only if it crosses the centre of a numeric box.
    let (y0, y1) = if numeric {
        let active = |y| (x0..x1).any(|x| luma(img, x, y) < 165 * 4);
        let mut start = y0;
        let mut best = (y0, y0);
        for y in y0..=y1 {
            if y == y1 || !active(y) {
                if y - start > best.1 - best.0 {
                    best = (start, y);
                }
                start = y + 1;
            }
        }
        let middle = (y0 + y1) / 2;
        if best.0 > middle || best.1 <= middle {
            return Vec::new();
        }
        best
    } else {
        (y0, y1)
    };
    let mut groups = Vec::new();
    let mut span: Option<(u32, u32, u32, u32)> = None;
    for x in x0..x1 {
        let mut ys = (y0..y1).filter(|&y| luma(img, x, y) < if numeric { 660 } else { 560 });
        if let Some(top) = ys.next() {
            let bottom = ys.next_back().unwrap_or(top);
            let section = span.get_or_insert((x, x, top, bottom));
            section.1 = x;
            section.2 = section.2.min(top);
            section.3 = section.3.max(bottom);
        } else if let Some(section) = span.take() {
            groups.push(section);
        }
    }
    groups.extend(span);
    groups
}

fn luma(img: &RgbImage, x: u32, y: u32) -> u16 {
    let [r, g, b] = img.get_pixel(x, y).0;
    r as u16 + 2 * g as u16 + (b as u16)
}

fn comma_tail(img: &RgbImage, w: &Word) -> bool {
    let groups = ink_columns(img, w, true);
    // Touching digits in the integer part are common. The separator
    // and both fractional digits must still have distinct ink bounds.
    if groups.len() > w.text.len() || groups.len() < 4 {
        return false;
    }
    let i = groups.len() - 3;
    let (x0, x1, y0, y1) = groups[i];
    let left = groups[i - 1];
    let right = groups[i + 1];
    let h = right.3 - right.2 + 1;
    let baseline = left.3.max(right.3);
    let last = groups[i + 2];
    h >= 12
        && last.3.abs_diff(right.3) <= h / 8
        && last.2.abs_diff(right.2) <= h / 8
        && left.2.abs_diff(right.2) <= h / 6
        && left.3.abs_diff(right.3) <= h / 10
        && y1 >= baseline + (h / 10).max(2)
        && y0 > right.2 + h / 2
        && y0 < baseline
        && y1 - y0 < h / 2
        && y1 - y0 > x1 - x0
}

// A number sign has two full-width crossbars and two separated stems.
// Only inspect labels immediately followed by a numeric field.
fn terminal_hash(img: &RgbImage, w: &Word) -> bool {
    let groups = ink_columns(img, w, false);
    let Some(&(x0, x1, y0, y1)) = groups.last() else {
        return false;
    };
    let (width, h) = (x1 - x0 + 1, y1 - y0 + 1);
    if width < 10 || h < 12 || width * 2 < h || width > h * 2 || groups.len() < 3 {
        return false;
    }
    let mut bars = 0;
    let mut was_bar = false;
    let mut stems = [0; 3];
    for y in y0..=y1 {
        let mut prev = false;
        let mut runs = 0;
        let mut n = 0;
        for x in x0..=x1 {
            let on = luma(img, x, y) < 560;
            if on {
                n += 1;
            }
            if on && !prev {
                runs += 1;
            }
            prev = on;
        }
        let bar = n * 10 >= width * 9;
        if bar && !was_bar {
            bars += 1;
        }
        if bars > 2 {
            return false;
        }
        if runs == 2 && !bar {
            stems[bars] += 1;
        }
        was_bar = bar;
    }
    bars == 2 && stems.iter().all(|&n| n >= 2)
}

// In a postal line permit a single n/r confusion, but only when
// the result is unique and the source spelling is unknown.
fn postal_variant(s: &str, d: &Dictionary) -> Option<String> {
    if !(8..=24).contains(&s.chars().count())
        || !s.starts_with(char::is_uppercase)
        || !s.chars().skip(1).all(char::is_lowercase)
        || d.contains(s)
    {
        return None;
    }
    let mut found = None;
    for (i, c) in s.char_indices() {
        let alt = match c {
            'n' => "r",
            'r' => "n",
            _ => continue,
        };
        let mut candidate = s.to_owned();
        candidate.replace_range(i..i + 1, alt);
        if d.freq(&candidate) >= 30 {
            if found.is_some() {
                return None;
            }
            found = Some(candidate);
        }
    }
    found
}

// A measured value may have been attached to the preceding field label.
// Require a printed gap before the digits and a unit after them.
fn split_measurement(line: &mut Line, img: &RgbImage, d: &Dictionary) -> usize {
    let mut changes = 0;
    for i in (0..line.words.len().saturating_sub(1)).rev() {
        let unit = &line.words[i + 1];
        if !matches!(
            unit.text.as_str(),
            "km" | "kg" | "mg" | "cm" | "mm" | "ml" | "kWh" | "kW" | "Hz" | "EUR" | "€"
        ) {
            continue;
        }
        let w = &line.words[i];
        let h = w.y1 - w.y0;
        if h < 10.
            || unit.x0 < w.x1 - h * 0.15
            || unit.x0 - w.x1 > h * 1.5
            || (unit.y1 - w.y1).abs() > h * 0.35
        {
            continue;
        }
        let label = w.text.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = &w.text[label.len()..];
        if !(1..=7).contains(&digits.len())
            || !(5..=32).contains(&label.len())
            || !label.split('-').all(|part| {
                part.chars().count() >= 3
                    && part.chars().all(char::is_alphabetic)
                    && d.contains(part)
            })
        {
            continue;
        }
        let groups = ink_columns(img, w, false);
        if groups.len() <= digits.len() {
            continue;
        }
        let cut = groups.len() - digits.len();
        let gap = groups[cut].0 - groups[cut - 1].1 - 1;
        if (gap as f32) < h * 0.5
            || groups
                .windows(2)
                .enumerate()
                .any(|(j, g)| j + 1 != cut && (g[1].0 - g[0].1 - 1) * 2 >= gap)
            || groups[cut..]
                .iter()
                .any(|g| ((g.3 - g.2 + 1) as f32) < h * 0.35)
        {
            continue;
        }
        let mut tail = w.clone();
        tail.text = digits.to_owned();
        tail.x0 = groups[cut].0 as f32;
        let head = &mut line.words[i];
        head.text.truncate(head.text.len() - tail.text.len());
        head.x1 = (groups[cut - 1].1 + 1) as f32;
        head.check_number = false;
        line.words.insert(i + 1, tail);
        changes += 1;
    }
    changes
}

fn repeated_ink(w: &Word, d: &Dictionary) -> bool {
    w.conf < 0.76
        && w.text.chars().any(|c| c.is_ascii_digit())
        && w.evidence.iter().any(|r| {
            r.ink >= 3 && r.confidence >= 0.97 && d.contains(&r.text) && r.text.chars().count() >= 5
        })
}

pub fn resolve_print(page: &mut PageText, dict: Option<&Dictionary>, img: &RgbImage) -> usize {
    let mut count = 0;
    let mut ink_lines = Vec::new();
    let mut commas = Vec::new();
    let mut stems = std::collections::HashSet::new();
    for (i, l) in page.lines.iter().enumerate() {
        if l.vertical != 0 {
            continue;
        }
        for w in &l.words {
            let stem = w.text.trim_end_matches(['.', ',', ':']);
            if stem.starts_with('I') && stem.len() >= 8 && stem.chars().all(char::is_alphabetic) {
                stems.insert(stem.to_owned());
            }
            if dict.is_some_and(|d| repeated_ink(w, d)) {
                ink_lines.push(i);
            }
            if amount(&w.text) && w.text.contains(',') {
                commas.push((i, w.x1, w.text.clone()));
            }
        }
    }
    for (i, l) in page.lines.iter_mut().enumerate() {
        let tax = l.words.iter().any(|v| {
            matches!(
                v.text
                    .trim_end_matches(['.', ':'])
                    .to_ascii_lowercase()
                    .as_str(),
                "mwst" | "ust" | "vat"
            )
        });
        let postal = l
            .words
            .iter()
            .position(|v| v.text.len() == 5 && v.text.bytes().all(|c| c.is_ascii_digit()));
        let mut numeric = false;
        for (k, w) in l.words.iter_mut().enumerate().rev() {
            let evidence = std::mem::take(&mut w.evidence);
            let followed_by_number = numeric;
            numeric = w.text.len() >= 3 && w.text.bytes().all(|c| c.is_ascii_digit());
            if l.vertical == 0
                && w.text.len() <= 10
                && w.text.contains('.')
                && amount(&w.text)
                && w.text.bytes().all(|c| c.is_ascii_digit() || c == b'.')
                && w.text.matches('.').count() == 1
            {
                let alt = w.text.replace('.', ",");
                let nearby = commas.iter().filter(|(j, x, _)| {
                    j.abs_diff(i) <= 4 && *j != i && (w.x1 - x).abs() < (w.y1 - w.y0) * 0.45
                });
                let repeated = nearby.clone().any(|(_, _, s)| s == &alt);
                let corroborated = evidence
                    .iter()
                    .any(|r| r.text == alt && r.raw > 0 && r.confidence >= 0.95)
                    && nearby.take(2).count() == 2;
                if (repeated || corroborated) && comma_tail(img, w) {
                    w.text = alt;
                    w.check_number = true;
                    count += 1;
                }
            }
            let Some(d) = dict else { continue };
            if l.vertical == 0
                && followed_by_number
                && w.text.len() >= 6
                && w.text.bytes().all(|b| b.is_ascii_uppercase())
                && !d.contains(&w.text)
                && d.contains(&w.text[..w.text.len() - 1])
                && terminal_hash(img, w)
            {
                w.text.pop();
                w.text.push('#');
                count += 1;
                continue;
            }
            // A leading 1 may be a capital I. Require another occurrence
            // of the same stem, a known full word and no further digits.
            if let Some(tail) = w.text.strip_prefix('1') {
                if (9..=28).contains(&tail.len()) && tail.chars().all(char::is_lowercase) {
                    let alt = format!("I{tail}");
                    if d.freq(&alt) >= 100
                        && (stems.contains(&alt)
                            || ["e", "en", "er", "es"].iter().any(|suffix| {
                                alt.strip_suffix(suffix)
                                    .is_some_and(|s| s.len() >= 8 && stems.contains(s))
                            }))
                    {
                        w.text = alt;
                        count += 1;
                        continue;
                    }
                }
            }
            if postal.is_some_and(|p| k == p + 1 || k == p + 2) {
                if let Some(name) = postal_variant(&w.text, d) {
                    w.text = name;
                    count += 1;
                    continue;
                }
            }
            // A filtered crop sometimes supplies a dropped letter as well as a
            // common i/l slip. Require the exact input as a one-letter deletion.
            if !evidence.is_empty()
                && w.text.chars().count() >= 8
                && w.text.chars().all(char::is_alphabetic)
                && !d.contains(&w.text)
            {
                let mut fixes = evidence
                    .iter()
                    .filter(|r| {
                        r.ink > 0
                            && r.confidence >= 0.8
                            && r.text.chars().count() == w.text.chars().count() + 1
                            && edit_distance(
                                &r.text.chars().collect::<Vec<_>>(),
                                &w.text.chars().collect::<Vec<_>>(),
                            ) == 1
                    })
                    .filter_map(|r| d.print_variant(&r.text));
                if let Some(fix) = fixes.next() {
                    if fixes.next().is_none() {
                        w.text = fix;
                        count += 1;
                        continue;
                    }
                }
            }
            let adjacent = ink_lines
                .iter()
                .filter(|j| i.abs_diff(**j) <= 2)
                .take(2)
                .count()
                >= 2;
            let mut candidates = evidence
                .iter()
                .filter(|r| plausible(w, r, d, tax, adjacent));
            if let Some(r) = candidates.next() {
                if candidates.next().is_none() {
                    w.text.clone_from(&r.text);
                    w.conf = r.confidence;
                    count += 1;
                }
            }
        }
        if l.vertical == 0 {
            count += join_fragments(l, dict);
            if let Some(d) = dict {
                count += split_measurement(l, img, d);
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    fn piece(text: &str, x: f32) -> Word {
        Word {
            text: text.into(),
            x0: x,
            x1: x + 50.,
            y0: 0.,
            y1: 20.,
            conf: 0.91,
            ..Default::default()
        }
    }

    #[test]
    fn date_requires_calendar_and_geometry() {
        for (day, year, x, expected) in [
            ("29.02.", "2024", 55., 1),
            ("29.02.", "2023", 55., 0),
            ("31.04.", "2024", 55., 0),
            ("28.04.", "2024", 75., 0),
            ("28.04.", "2O24", 52., 0),
        ] {
            let mut line = Line {
                words: vec![piece(day, 0.), piece(year, x)],
                ..Default::default()
            };
            line.words[1].check_number = true;
            assert_eq!(join_fragments(&mut line, None), expected);
            if expected == 1 {
                assert!(line.words[0].check_number);
                assert_eq!(line.text(), "29.02.2024");
            }
        }
    }

    #[test]
    fn isolated_separator_needs_a_descender() {
        let mut img = RgbImage::from_pixel(50, 20, image::Rgb([255; 3]));
        let w = piece("12.34", 0.);
        for x in [0, 10, 30, 40] {
            for y in 1..16 {
                img.put_pixel(x, y, image::Rgb([0; 3]));
            }
        }
        for y in 13..16 {
            img.put_pixel(21, y, image::Rgb([0; 3]));
        }
        assert!(!comma_tail(&img, &w));
        for y in 16..19 {
            img.put_pixel(21, y, image::Rgb([0; 3]));
        }
        assert!(comma_tail(&img, &w));
        let mut page = PageText {
            lines: vec![Line {
                words: vec![w],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(resolve_print(&mut page, None, &img), 0);
        page.lines.push(Line {
            words: vec![piece("12,34", 0.)],
            ..Default::default()
        });
        assert_eq!(resolve_print(&mut page, None, &img), 1);
        assert!(page.lines[0].words[0].check_number);
    }

    #[test]
    fn touching_digits_and_nearby_row_need_printed_tail() {
        let mut img = RgbImage::from_pixel(60, 40, image::Rgb([255; 3]));
        for x in 0..50 {
            img.put_pixel(x, 39, image::Rgb([0; 3]));
            if x < 16 || x == 30 || x == 43 {
                for y in 5..30 {
                    img.put_pixel(x, y, image::Rgb([0; 3]));
                }
            }
        }
        let mut w = piece("35.91", 0.);
        w.y1 = 40.;
        for y in 27..30 {
            img.put_pixel(21, y, image::Rgb([0; 3]));
        }
        assert!(!comma_tail(&img, &w));
        for y in 30..34 {
            img.put_pixel(21, y, image::Rgb([0; 3]));
        }
        assert!(comma_tail(&img, &w));
    }

    #[test]
    fn two_stems_are_insufficient_without_crossbars() {
        let mut img = RgbImage::from_pixel(50, 20, image::Rgb([255; 3]));
        let w = piece("ORDERN", 0.);
        for x in [3, 12, 22, 34, 44] {
            for y in 1..19 {
                img.put_pixel(x, y, image::Rgb([0; 3]));
            }
        }
        assert!(!terminal_hash(&img, &w));
        for y in [6, 12] {
            for x in 31..48 {
                img.put_pixel(x, y, image::Rgb([0; 3]));
            }
        }
        assert!(terminal_hash(&img, &w));
    }
}
