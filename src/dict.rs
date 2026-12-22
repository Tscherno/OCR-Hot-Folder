//! Language dictionaries for checking recognised words. Word lists: models/dict/<lang>.txt,
//! "word count" per line (FrequencyWords, CC BY-SA 4.0, see
//! models/README.md). A word that is not in the dictionary is replaced
//! by the most frequent dictionary word that one typical recognition slip away from it.

use crate::ocr::PageText;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

pub struct Dictionary {
    words: HashMap<String, u32>,
}

/// Tesseract-style language code → word list name.
fn list_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "deu" => "de",
        "eng" => "en",
        "fra" => "fr",
        "ita" => "it",
        "spa" => "es",
        "nld" => "nl",
        "por" => "pt",
        "pol" => "pl",
        _ => return None,
    })
}

static CACHE: OnceLock<Mutex<HashMap<String, Arc<Dictionary>>>> = OnceLock::new();

/// The combined dictionary of the given languages (cached).
pub fn for_languages(langs: &[String]) -> Option<Arc<Dictionary>> {
    let mut names: Vec<&str> = langs.iter().filter_map(|l| list_name(l)).collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        return None;
    }
    let key = names.join("+");
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(d) = cache.lock().unwrap().get(&key) {
        return Some(d.clone());
    }
    let dir = crate::ocr::models_dir().join("dict");
    let mut words: HashMap<String, u32> = HashMap::new();
    for n in &names {
        let Ok(s) = std::fs::read_to_string(dir.join(format!("{n}.txt"))) else { continue };
        for line in s.lines() {
            let mut it = line.split_whitespace();
            let (Some(w), Some(c)) = (it.next(), it.next()) else { continue };
            let c: u32 = c.parse().unwrap_or(1);
            if w.chars().all(|ch| ch.is_alphabetic()) {
                let e = words.entry(w.to_lowercase()).or_insert(0);
                *e = (*e).max(c);
            }
        }
    }
    if words.is_empty() {
        return None;
    }
    let d = Arc::new(Dictionary { words });
    cache.lock().unwrap().insert(key, d.clone());
    Some(d)
}

/// Typical recognition slips: (what was read, what it probably is, weight).
const CONFUSIONS: &[(&str, &str, f32)] = &[
    ("a", "ä", 3.0), ("o", "ö", 3.0), ("u", "ü", 3.0), ("A", "Ä", 3.0), ("O", "Ö", 3.0), ("U", "Ü", 3.0),
    ("B", "ß", 2.0), ("ss", "ß", 1.5), ("rn", "m", 2.5), ("m", "rn", 2.0), ("cl", "d", 2.0), ("vv", "w", 2.0),
    ("l", "i", 2.0), ("i", "l", 2.0), ("I", "l", 2.0), ("l", "I", 1.5), ("1", "l", 2.0), ("0", "o", 2.0),
    ("c", "e", 2.0), ("e", "c", 1.5), ("n", "h", 1.5), ("h", "n", 1.5), ("t", "f", 1.5), ("f", "t", 1.5),
    ("ii", "ü", 2.0), ("li", "h", 1.5), ("ri", "n", 2.0), ("é", "e", 1.5), ("è", "e", 1.5),
];

const LETTERS: &str = "abcdefghijklmnopqrstuvwxyzäöüßéèàáâêîôûçñ";

impl Dictionary {
    pub fn contains(&self, w: &str) -> bool {
        self.words.contains_key(&w.to_lowercase())
    }

    /// German-style compound: two or three known parts of at least 3 letters, joined
    /// directly or with a linking "s", "es", "n", "en" or "e" (Leistung-s-abrechnung).
    pub fn is_compound(&self, w: &str) -> bool {
        let lw = w.to_lowercase();
        let chars: Vec<char> = lw.chars().collect();
        self.split_parts(&chars, 0, 3)
    }

    fn split_parts(&self, c: &[char], depth: usize, max: usize) -> bool {
        if depth > 0 {
            let whole: String = c.iter().collect();
            if c.len() >= 3 && self.freq(&whole) >= 5 {
                return true;
            }
        }
        if depth + 1 >= max + 1 || c.len() < 6 {
            return false;
        }
        for i in 3..=c.len().saturating_sub(3) {
            let head: String = c[..i].iter().collect();
            if self.freq(&head) < 5 {
                continue;
            }
            let rest = &c[i..];
            if self.split_parts(rest, depth + 1, max) {
                return true;
            }
            for link in ["s", "es", "n", "en", "e"] {
                let lc: Vec<char> = link.chars().collect();
                if rest.len() > lc.len() + 3 && rest[..lc.len()] == lc[..] && self.split_parts(&rest[lc.len()..], depth + 1, max) {
                    return true;
                }
            }
        }
        false
    }

    pub(crate) fn freq(&self, w: &str) -> u32 {
        self.words.get(&w.to_lowercase()).copied().unwrap_or(0)
    }

    /// A plural can be absent even though both its singular and the
    /// plural of its final component are frequent. Require both witnesses.
    fn printed_plural(&self, word: &str) -> Option<String> {
        if !word.starts_with(char::is_uppercase)
            || !word.ends_with("ungen")
            || word.chars().count() < 9
            || self.contains(word.strip_suffix("en")?)
        {
            return None;
        }
        let mut candidate = None;
        for (i, _) in word.strip_suffix("ungen")?.match_indices('n') {
            let mut alt = word.to_owned();
            alt.replace_range(i..i + 1, "h");
            if self.freq(alt.strip_suffix("en")?) < 10 {
                continue;
            }
            let supported = alt
                .char_indices()
                .skip(2)
                .take_while(|(k, _)| *k < i)
                .any(|(k, _)| alt[k..].chars().count() >= 8 && self.freq(&alt[k..]) >= 100);
            if supported {
                if candidate.is_some() {
                    return None;
                }
                candidate = Some(alt);
            }
        }
        candidate
    }

    /// Small print can lose both dots or one stem even at high model
    /// confidence. Limit this pass to unique, single-glyph neighbours.
    pub(crate) fn print_variant(&self, word: &str) -> Option<String> {
        let n = word.chars().count();
        if !(6..=30).contains(&n) || !word.chars().all(char::is_alphabetic)
            || !word.chars().skip(1).all(char::is_lowercase)
            // Reject attested words, but do not infer validity by joining
            // unrelated fragments of the multilingual dictionaries.
            || self.contains(word) {
            return None;
        }
        let lower = word.to_lowercase();
        let mut candidate = None;
        for (i, c) in lower.char_indices() {
            let replacement = match c {
                'a' => 'ä', 'o' => 'ö', 'u' => 'ü',
                'n' if n >= 7 => 'm', 'm' if n >= 7 => 'n',
                'i' if n >= 7 => 'l', 'l' if n >= 7 => 'i',
                _ => continue,
            };
            let mut alt = lower.clone();
            alt.replace_range(i..i + c.len_utf8(), &replacement.to_string());
            let freq = self.freq(&alt);
            if freq == 0 { continue; }
            if candidate.is_some() { return None; }
            candidate = Some((alt, freq));
        }
        let plural = self.printed_plural(word);
        if candidate.is_none() { return plural; }
        if plural.is_some() { return None; }
        let (alt, freq) = candidate?;
        if freq < if n >= 10 { 5 } else { 50 } { return None; }
        Some(match_case(word, &alt))
    }

    /// Best correction for an unknown word, or None.
    pub fn suggest(&self, word: &str, conf: f32) -> Option<String> {
        let n = word.chars().count();
        // Only words the recogniser was unsure about; sure readings are kept (names, terms).
        if conf >= 0.9 || n < 3 || !word.chars().all(|c| c.is_alphabetic()) || self.contains(word) || self.is_compound(word) {
            return None;
        }
        // Long words are often compounds that no word list holds: only fix them when unsure.
        if n >= 10 && conf > 0.8 {
            return None;
        }
        // All capitals of four or more letters: abbreviations and names, leave them.
        if n >= 2 && word.chars().all(|c| c.is_uppercase()) && n <= 5 {
            return None;
        }
        let mut best: Option<(String, f32)> = None;
        // Plain edits need a clearly unsure reading and a common word; typical slips less so.
        let plain_ok = conf < 0.75;
        let mut consider = |cand: String, weight: f32| {
            let f = self.freq(&cand);
            let cn = cand.chars().count();
            if cn < 3 || cn + 1 < n || f < if weight >= 1.5 { 3 } else { 50 } {
                return;
            }
            if weight < 1.5 && !plain_ok {
                return;
            }
            let score = (f as f32).ln() * weight;
            if best.as_ref().map(|b| score > b.1).unwrap_or(true) {
                best = Some((cand, score));
            }
        };
        // Weighted recognition confusions.
        for (from, to, w) in CONFUSIONS {
            let mut start = 0;
            while let Some(pos) = word[start..].find(from) {
                let at = start + pos;
                let cand = format!("{}{}{}", &word[..at], to, &word[at + from.len()..]);
                consider(cand, *w);
                start = at + from.len().max(1);
                if start >= word.len() {
                    break;
                }
            }
        }
        // Plain single edits, weighted lower.
        let chars: Vec<char> = word.chars().collect();
        let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
        for i in 0..chars.len() {
            // deletion
            let d: String = chars.iter().enumerate().filter(|(k, _)| *k != i).map(|(_, c)| *c).collect();
            consider(d, 1.0);
            // substitution
            for l in LETTERS.chars() {
                if l != lower(chars[i]) {
                    let mut s = chars.clone();
                    s[i] = if chars[i].is_uppercase() { l.to_uppercase().next().unwrap_or(l) } else { l };
                    consider(s.into_iter().collect(), 1.0);
                }
            }
            // transposition
            if i + 1 < chars.len() {
                let mut s = chars.clone();
                s.swap(i, i + 1);
                consider(s.into_iter().collect(), 1.0);
            }
        }
        for i in 0..=chars.len() {
            for l in LETTERS.chars() {
                let mut s = chars.clone();
                s.insert(i, l);
                consider(s.into_iter().collect(), 0.8);
            }
        }
        best.map(|(w, _)| match_case(word, &w))
    }
}

/// Give the suggestion the capitalisation of the word that was read.
fn match_case(orig: &str, cand: &str) -> String {
    if orig.chars().count() > 1 && orig.chars().all(|c| !c.is_alphabetic() || c.is_uppercase()) {
        return cand.to_uppercase();
    }
    let first_upper = orig.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
    let mut out: String = cand.to_lowercase();
    if first_upper {
        let mut cs = out.chars();
        if let Some(f) = cs.next() {
            out = f.to_uppercase().collect::<String>() + cs.as_str();
        }
    }
    out
}

/// Written with capitals inside.
const MIXED_CASE: &[&str] = &["GmbH", "gGmbH", "mbH", "MwSt", "USt", "UStG", "EStG", "kWh", "MWh", "PayPal", "eBay", "WhatsApp", "YouTube", "LinkedIn", "iPhone", "iPad", "McDonald"];

/// A word with an odd mix such as "rEchnung" or
/// "RechNung" gets the usual form: all capitals stay, otherwise first letter as read.
pub fn auto_case(page: &mut PageText, d: Option<&Dictionary>) -> usize {
    let mut n = 0;
    for l in page.lines.iter_mut() {
        for w in l.words.iter_mut() {
            let letters: Vec<char> = w.text.chars().filter(|c| c.is_alphabetic()).collect();
            if letters.len() < 3 {
                continue;
            }
            let upper = letters.iter().filter(|c| c.is_uppercase()).count();
            let first_upper = letters[0].is_uppercase();
            let rest_upper = letters[1..].iter().filter(|c| c.is_uppercase()).count();
            // Normal patterns: all lower, all upper, Capitalised.
            if upper == 0 || upper == letters.len() || (first_upper && rest_upper == 0) {
                continue;
            }
            let core = w.text.trim_matches(|c: char| !c.is_alphabetic());
            if MIXED_CASE.contains(&core) {
                continue;
            }
            // Mostly capitals: an all-caps word with a slip.
            let make_upper = upper * 10 >= letters.len() * 7;
            let fixed: String = if make_upper {
                w.text.to_uppercase()
            } else {
                let mut seen = false;
                w.text
                    .chars()
                    .map(|c| {
                        if c.is_alphabetic() {
                            let out = if !seen && first_upper { c.to_uppercase().next().unwrap_or(c) } else { c.to_lowercase().next().unwrap_or(c) };
                            seen = true;
                            out
                        } else {
                            c
                        }
                    })
                    .collect()
            };
            // Mixed case words a dictionary knows as such (e.g. "McDonald") stay.
            if let Some(d) = d {
                if !d.contains(&fixed) && d.contains(&w.text) {
                    continue;
                }
            }
            if fixed != w.text {
                w.text = fixed;
                n += 1;
            }
        }
    }
    n
}

/// Apply the extra quality-mode pass without changing numbers or identifiers.
pub fn restore_print(page: &mut PageText, d: &Dictionary) -> usize {
    let mut changes = 0;
    for w in page.lines.iter_mut().flat_map(|line| &mut line.words) {
        if w.text.chars().any(|c| c.is_numeric() || matches!(c, '@' | '/' | '_' | '-')) { continue; }
        let core = w.text.trim_matches(|c: char| !c.is_alphabetic());
        if let Some(alt) = d.print_variant(core) {
            w.text = w.text.replacen(core, &alt, 1);
            changes += 1;
        }
    }
    changes
}

pub fn correct_page(page: &mut PageText, d: &Dictionary) -> usize {
    let mut n = 0;
    for l in page.lines.iter_mut() {
        for w in l.words.iter_mut() {
            // Keep leading/trailing punctuation.
            let t = w.text.clone();
            let start = t.find(|c: char| c.is_alphabetic()).unwrap_or(t.len());
            let end = t.rfind(|c: char| c.is_alphabetic()).map(|i| i + t[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1)).unwrap_or(start);
            if start >= end {
                continue;
            }
            let core = &t[start..end];
            if let Some(s) = d.suggest(core, w.conf) {
                if s != core {
                    w.text = format!("{}{}{}", &t[..start], s, &t[end..]);
                    n += 1;
                }
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dict() -> Dictionary {
        let mut words = HashMap::new();
        for (w, c) in [("für", 1000u32), ("über", 900), ("rechnung", 500), ("modern", 50), ("straße", 300), ("mit", 2000), ("leistung", 400), ("abrechnung", 80)] {
            words.insert(w.to_string(), c);
        }
        Dictionary { words }
    }
    #[test]
    fn odd_capitals_are_repaired_but_gmbh_stays() {
        let read = |text: &str| {
            let word = crate::ocr::Word { text: text.into(), ..Default::default() };
            let mut page = PageText { lines: vec![crate::ocr::Line { words: vec![word], ..Default::default() }], ..Default::default() };
            auto_case(&mut page, Some(&dict()));
            page.lines[0].words[0].text.clone()
        };
        assert_eq!(["RechNung", "GmbH", "(GmbH),", "MwSt."].map(read), ["Rechnung", "GmbH", "(GmbH),", "MwSt."]);
    }
    #[test]
    fn unambiguous_print_variants_only() {
        let mut d = dict();
        for word in ["spätestens", "müssen", "mussten", "müssten", "pumpkin", "sorgfältig", "lieferdatum"] {
            d.words.insert(word.into(), 100);
        }
        assert_eq!(d.print_variant("spatestens").as_deref(), Some("spätestens"));
        assert_eq!(d.print_variant("Punpkin").as_deref(), Some("Pumpkin"));
        assert_eq!(d.print_variant("sorgfäitig").as_deref(), Some("sorgfältig"));
        assert_eq!(d.print_variant("Lieferdatun").as_deref(), Some("Lieferdatum"));
        for safe in ["mussten", "SPATESTENS", "SPatestens", "spatestens1", "3,99", "fruh"] {
            assert_eq!(d.print_variant(safe), None);
        }
        d.words.insert("spatestems".into(), 90);
        assert!(d.print_variant("spatestens").is_none());
    }
    #[test]
    fn supported_print_needs_evidence_and_preserves_numbers() {
        use crate::ocr::{Line, Word};
        use crate::quality::{record_readings, resolve_print};
        let mut d = dict();
        for word in ["garden", "harbor", "following", "forest", "collagen"] {
            d.words.insert(word.into(), 500);
        }
        let img = image::RgbImage::new(1, 1);
        let line = |text: &str, conf| Line {
            words: vec![Word {
                text: text.into(),
                x1: 90.,
                y1: 20.,
                conf,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut page = PageText::default();
        for (src, alt) in [
            ("G41d2n", "Garden"),
            ("H4r6or", "Harbor"),
            ("123456", "Forest"),
            ("C0111234", "Collagen"),
        ] {
            let mut l = line(src, 0.53);
            record_readings(&mut l, &[], &vec![line(alt, 0.99); 4]);
            page.lines.push(l);
        }
        let mut isolated = PageText {
            lines: vec![page.lines[0].clone()],
            ..Default::default()
        };
        assert_eq!(resolve_print(&mut isolated, Some(&d), &img), 0);
        // A numeric identifier is never an alphabetic word, even if the filtered crops agree.
        page.lines[3].words[0].conf = 0.97;
        assert_eq!(resolve_print(&mut page, Some(&d), &img), 2);
        assert_eq!(page.lines[2].text(), "123456");
        assert_eq!(page.lines[3].text(), "C0111234");
        for (src, alt, expected) in [
            ("Fo1lowing", "Following", "Following"),
            ("A1-123", "Forest", "A1-123"),
            ("231N.Fo1lowing", "232N.Following", "231N.Fo1lowing"),
        ] {
            let mut l = line(src, 0.97);
            record_readings(&mut l, &[line(alt, 0.93)], &[]);
            page.lines = vec![l];
            resolve_print(&mut page, Some(&d), &img);
            assert_eq!(page.lines[0].text(), expected);
        }
    }

    #[test]
    fn lexical_context_limits_corrections() {
        use crate::ocr::{Line, Word};
        use crate::quality::{record_readings, resolve_print};
        let mut d = dict();
        for word in ["altenberg", "following", "netto", "netta"] {
            d.words.insert(word.into(), 500);
        }
        let line = |text: &str| Line {
            words: text
                .split_whitespace()
                .enumerate()
                .map(|(i, part)| {
                    let x = i as f32 * 42.;
                    Word {
                        text: part.into(),
                        x0: x,
                        x1: x + 40.,
                        y1: 20.,
                        conf: 0.93,
                        ..Default::default()
                    }
                })
                .collect(),
            ..Default::default()
        };
        let mut page = PageText::default();
        for text in ["12345 Altenbeng", "Haus Altenbeng", "Fol lowing", "MwSt Netta", "Frau Netta"] {
            let mut l = line(text);
            if text.ends_with("Netta") {
                record_readings(&mut l, &[line(&text.replace("Netta", "Netto"))], &[]);
            }
            page.lines.push(l);
        }
        let img = image::RgbImage::new(1, 1);
        assert_eq!(resolve_print(&mut page, Some(&d), &img), 3);
        assert_eq!(
            page.lines.iter().map(Line::text).collect::<Vec<_>>(),
            ["12345 Altenberg", "Haus Altenbeng", "Following", "MwSt Netto", "Frau Netta"]
        );
    }

    #[test]
    fn plural_correction_needs_two_dictionary_entries() {
        let mut d = dict();
        d.words.insert("auszahlung".into(), 80);
        assert!(d.print_variant("Auszanlungen").is_none());
        d.words.insert("zahlungen".into(), 200);
        assert_eq!(d.print_variant("Auszanlungen").as_deref(), Some("Auszahlungen"));
        d.words.insert("auszanlung".into(), 3);
        assert!(d.print_variant("Auszanlungen").is_none());
    }

    #[test]
    fn capital_i_requires_a_matching_stem_on_the_page() {
        use crate::ocr::{Line, Word};
        let mut d = dict();
        d.words.insert("informative".into(), 500);
        let img = image::RgbImage::new(1, 1);
        let line = |text: &str| Line {
            words: vec![Word {
                text: text.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut page = PageText {
            lines: vec![line("1nformative"), line("1nformative1")],
            ..Default::default()
        };
        assert_eq!(crate::quality::resolve_print(&mut page, Some(&d), &img), 0);
        page.lines.push(line("Informativ."));
        assert_eq!(crate::quality::resolve_print(&mut page, Some(&d), &img), 1);
        assert_eq!(page.lines[0].text(), "Informative");
        assert_eq!(page.lines[1].text(), "1nformative1");
    }

    #[test]
    fn measured_values_need_a_gap_label_and_unit() {
        use crate::ocr::{Line, Word};
        let mut d = dict();
        d.words.insert("strecke".into(), 300);
        let mut img = image::RgbImage::from_pixel(220, 30, image::Rgb([255; 3]));
        for x in [3, 13, 23, 33, 43, 53, 63, 107, 117] {
            for y in 4..23 {
                img.put_pixel(x, y, image::Rgb([0; 3]));
            }
        }
        let line = |unit: &str| Line {
            words: vec![
                Word {
                    text: "Strecke42".into(),
                    x1: 120.,
                    y1: 30.,
                    check_number: true,
                    ..Default::default()
                },
                Word {
                    text: unit.into(),
                    x0: 126.,
                    x1: 158.,
                    y1: 30.,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut page = PageText {
            lines: vec![line("km"), line("AB")],
            ..Default::default()
        };
        assert_eq!(crate::quality::resolve_print(&mut page, Some(&d), &img), 1);
        assert_eq!(page.lines[0].text(), "Strecke 42 km");
        assert!(page.lines[0].words[1].check_number);
        assert_eq!(page.lines[1].text(), "Strecke42 AB");
        for x in 64..107 {
            img.put_pixel(x, 8, image::Rgb([0; 3]));
        }
        page.lines = vec![line("km")];
        assert_eq!(crate::quality::resolve_print(&mut page, Some(&d), &img), 0);
    }

    #[test]
    fn dictionary_split_requires_visible_gap() {
        use crate::ocr::{Line, Word};
        use image::{Rgb, RgbImage};
        for gap in [false, true] {
            let pic = RgbImage::from_fn(100, 19, |x,_| {
                let ink = x % 10 < 8 && (!gap || x / 10 != 3);
                Rgb([if ink {0} else {255}; 3])
            });
            let w = Word { text:"mitmodern".into(), x1:100., y1:19., ..Default::default() };
            let mut page=PageText {lines:vec![Line{words:vec![w], ..Default::default()}], ..Default::default()};
            assert_eq!(crate::quality::split_print(&mut page,&pic,&dict()), usize::from(gap));
            assert_eq!(page.lines[0].text(), if gap {"mit modern"} else {"mitmodern"});
        }
    }
    #[test]
    fn fixes_typical_slips() {
        let d = dict();
        assert_eq!(d.suggest("fur", 0.7).as_deref(), Some("für"));
        assert_eq!(d.suggest("Uber", 0.7).as_deref(), Some("Über"));
        assert_eq!(d.suggest("Rechnurig", 0.7).as_deref(), Some("Rechnung"));
        assert_eq!(d.suggest("rnodern", 0.7).as_deref(), Some("modern"));
        assert_eq!(d.suggest("StraBe", 0.7).as_deref(), Some("Straße"));
        assert_eq!(d.suggest("mit", 0.7), None);
        assert_eq!(d.suggest("IBAN", 0.7), None);
        assert!(d.is_compound("Leistungsabrechnung"));
        assert_eq!(d.suggest("Leistungsabrechnung", 0.5), None);
        assert!(!d.is_compound("Leistungsxyzrechnung"));
    }
}
