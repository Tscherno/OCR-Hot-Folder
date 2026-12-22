//! Output file names from a pattern: `{name}_{date}` and the like.

use crate::tr;
use chrono::{DateTime, Local};
use std::path::{Path, PathBuf};

/// What can stand in a pattern, in the order the page offers it.
pub const TOKENS: &[&str] = &["name", "date", "time", "number", "year", "month", "day", "ext"];

const INVALID: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
/// Windows gives these names to devices, with any extension.
const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4",
    "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

pub struct NameParts<'a> {
    pub name: &'a str,
    pub ext: &'a str,
    pub when: DateTime<Local>,
    pub number: i64,
}

fn value(token: &str, p: &NameParts) -> Option<String> {
    Some(match token {
        "name" => p.name.to_string(),
        "ext" => p.ext.trim_start_matches('.').to_string(),
        "date" => p.when.format("%Y-%m-%d").to_string(),
        "time" => p.when.format("%H-%M-%S").to_string(),
        "year" => p.when.format("%Y").to_string(),
        "month" => p.when.format("%m").to_string(),
        "day" => p.when.format("%d").to_string(),
        "number" => format!("{:04}", p.number.max(0)),
        _ => return None,
    })
}

/// The first `{…}` in a pattern that means nothing.
pub fn unknown_token(pattern: &str) -> Option<String> {
    pattern.split('{').skip(1).filter_map(|s| s.split_once('}')).map(|(t, _)| t).find(|t| !TOKENS.contains(t)).map(|t| format!("{{{t}}}"))
}

pub fn build_name(pattern: &str, p: &NameParts) -> String {
    let pattern = if pattern.trim().is_empty() { "{name}" } else { pattern.trim() };
    // Once from left to right: a file name that contains "{date}" itself stays as it is.
    let mut s = String::new();
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        s.push_str(&rest[..i]);
        rest = &rest[i..];
        match rest[1..].split_once('}').and_then(|(t, after)| Some((value(t, p)?, after))) {
            Some((v, after)) => {
                s.push_str(&v);
                rest = after;
            }
            None => {
                s.push('{');
                rest = &rest[1..];
            }
        }
    }
    s.push_str(rest);
    let s: String = s.chars().map(|c| if INVALID.contains(&c) || c.is_control() { '_' } else { c }).collect();
    // Windows drops trailing dots and spaces; "." and ".." are folders.
    let s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() {
        return tr!("Document", "Dokument");
    }
    let stem = s.split('.').next().unwrap_or("").trim_end().to_lowercase();
    if RESERVED.contains(&stem.as_str()) { format!("_{s}") } else { s }
}

/// `dir/name.ext`, adding " (n)" when the file already exists.
pub fn unique_path(dir: &Path, name: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{name}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 1..10000 {
        let p = dir.join(format!("{name} ({n}).{ext}"));
        if !p.exists() {
            return p;
        }
    }
    // 10,000 files of the same name: add the time rather than overwrite one of them.
    loop {
        let p = dir.join(format!("{name} ({}).{ext}", Local::now().format("%Y%m%d-%H%M%S%.6f")));
        if !p.exists() {
            return p;
        }
    }
}

pub fn uses_number(pattern: &str) -> bool {
    pattern.contains("{number}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn build(pattern: &str, name: &str) -> String {
        let when = Local.with_ymd_and_hms(2026, 12, 4, 9, 5, 7).unwrap();
        build_name(pattern, &NameParts { name, ext: ".tif", when, number: 7 })
    }

    #[test]
    fn tokens() {
        assert_eq!(build("{name}_{ext}_{date}_{time}_{number}", "Scan"), "Scan_tif_2026-12-04_09-05-07_0007");
        assert_eq!(build("{day}.{month}.{year}", "Scan"), "04.12.2026");
        assert_eq!(build("", "Scan"), "Scan");
        assert_eq!(build("{name}", "{date}"), "{date}", "only the pattern is filled in");
        assert_eq!(build("a{b", "Scan"), "a{b");
        assert_eq!(unknown_token("{name}_{datum}"), Some("{datum}".into()));
        assert_eq!(unknown_token("{name}_{date}"), None);
    }

    #[test]
    fn names_every_system_accepts() {
        assert_eq!(build("a/b:{name}", "x?y"), "a_b_x_y");
        assert_eq!(build("{name}", "CON"), "_CON");
        assert_eq!(build("{name}", "nul.scan"), "_nul.scan");
        assert_eq!(build("{name}", "Console"), "Console");
        assert_eq!(build("{name}", "Ende. "), "Ende");
        assert_eq!(build("{name}", ".."), "Document");
    }
}
