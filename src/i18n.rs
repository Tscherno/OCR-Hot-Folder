//! The two languages of the service. One setting for everything it writes: the web page,
//! messages, log files and notifications.
//!
//! `tr!("English {x}", "Deutsch {x}")` gives a `String` in the current language. Both texts
//! stand next to each other in the source, so neither is forgotten; both are checked by the
//! compiler like any `format!`. Values that are not plain variables follow after `;`.

#[cfg(not(test))]
mod current {
    use std::sync::atomic::{AtomicBool, Ordering};
    static GERMAN: AtomicBool = AtomicBool::new(false);
    pub fn german() -> bool {
        GERMAN.load(Ordering::Relaxed)
    }
    pub fn set(german: bool) {
        GERMAN.store(german, Ordering::Relaxed);
    }
}

/// Tests run side by side: each thread has a language of its own, English unless changed.
#[cfg(test)]
mod current {
    thread_local!(static GERMAN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    pub fn german() -> bool {
        GERMAN.get()
    }
    pub fn set(german: bool) {
        GERMAN.set(german);
    }
}

pub fn german() -> bool {
    current::german()
}

pub fn code() -> &'static str {
    if german() { "de" } else { "en" }
}

/// Use the language with this code ("de", otherwise English).
pub fn set(code: &str) {
    current::set(code == "de");
}

/// The better of the two languages for an `Accept-Language` header or a locale name:
/// whichever is named first, English if neither is.
pub fn preferred(accept: &str) -> &'static str {
    let first = accept
        .split(',')
        .map(|part| part.split([';', '-', '_', '.']).next().unwrap_or("").trim().to_ascii_lowercase())
        .find(|l| l == "de" || l == "en");
    if first.as_deref() == Some("de") { "de" } else { "en" }
}

macro_rules! tr {
    ($en:literal, $de:literal $(; $($arg:tt)*)?) => {
        if $crate::i18n::german() { format!($de $(, $($arg)*)?) } else { format!($en $(, $($arg)*)?) }
    };
}

pub(crate) use tr;

/// Log lines about something that went wrong start with one of these words. Written and
/// recognised here only, so the history can pick them out in either language.
pub fn error(text: impl std::fmt::Display) -> String {
    tr!("Error: {text}", "Fehler: {text}")
}

pub fn warning(text: impl std::fmt::Display) -> String {
    tr!("Warning: {text}", "Warnung: {text}")
}

/// Whether a log line (of either language) reports an error or a warning.
pub fn is_problem(line: &str) -> bool {
    ["Error", "Warning", "Fehler", "Warnung"].iter().any(|w| line.trim_start().starts_with(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_from_the_browser() {
        assert_eq!(preferred("de-DE,de;q=0.9,en;q=0.8"), "de");
        assert_eq!(preferred("fr-FR,en;q=0.8,de;q=0.5"), "en");
        assert_eq!(preferred("fr,it"), "en");
        assert_eq!(preferred("de_DE.UTF-8"), "de");
        assert_eq!(preferred(""), "en");
    }

    #[test]
    fn problems_are_recognised_in_both_languages() {
        assert!(is_problem("Fehler: kaputt") && is_problem("Warning: odd"));
        assert!(!is_problem("Page 1/2: 30 lines recognised."));
        let n = 3;
        assert_eq!(tr!("{n} files, {}", "{n} Dateien, {}"; n + 1), "3 files, 4");
    }

    /// The texts of the web page: everything passed to t() has a German entry, none is left over.
    #[test]
    fn the_page_is_translated_completely() {
        use std::collections::BTreeSet;
        let literal = |text: &'static str| Some(text.strip_prefix('"')?.split_once('"')?.0);
        let page = include_str!("../assets/app.js");
        let used: BTreeSet<_> = page
            .match_indices("t(\"")
            .filter(|(i, _)| !page[..*i].ends_with(|c: char| c.is_alphanumeric() || c == '.' || c == '_'))
            .filter_map(|(i, _)| literal(&page[i + 2..]))
            .collect();
        let german: BTreeSet<_> =
            include_str!("../assets/lang.js").lines().filter(|l| l.contains("\": \"")).filter_map(|l| literal(l.trim_start())).collect();
        assert!(used.len() > 200);
        assert_eq!(used.difference(&german).collect::<Vec<_>>(), Vec::<&&str>::new(), "without a German text");
        assert_eq!(german.difference(&used).collect::<Vec<_>>(), Vec::<&&str>::new(), "no longer used");
    }
}
