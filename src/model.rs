//! What the service stores: tasks, settings and the state of the tasks.
//! `migrate.rs` reads the task files of versions before 0.2.

use crate::tr;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ---------------------------------------------------------------- where files come from

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Combine {
    /// Every file becomes a document.
    File,
    /// All files of a folder become one document.
    Folder,
}

/// What happens to the originals of a finished document.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Originals {
    Move,
    /// They stay; the service remembers which ones it has done.
    Keep,
    Delete,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Input {
    pub folder: String,
    pub subfolders: bool,
    pub combine: Combine,
    pub originals: Originals,
    pub done_folder: String,
    /// For files that still fail after the last attempt. Empty: they stay where they are
    /// and are skipped until they change.
    pub error_folder: String,
}

impl Default for Input {
    fn default() -> Self {
        Input {
            folder: "/data/input".into(),
            subfolders: false,
            combine: Combine::File,
            originals: Originals::Move,
            done_folder: "/data/processed".into(),
            error_folder: "/data/failed".into(),
        }
    }
}

// ---------------------------------------------------------------- when it starts

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum When {
    /// As soon as a complete file is in the folder.
    Arrival,
    /// On the chosen days of the week.
    Weekly,
    /// On one day of the month.
    Monthly,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Start {
    pub when: When,
    /// Monday to Sunday.
    pub days: [bool; 7],
    /// Local time "HH:MM".
    pub time: String,
    /// 1 to 31; shorter months use their last day.
    pub month_day: u32,
}

impl Default for Start {
    fn default() -> Self {
        Start { when: When::Arrival, days: [true; 7], time: "20:00".into(), month_day: 1 }
    }
}

// ---------------------------------------------------------------- what happens to a page

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Accuracy {
    /// Large model, a second look at uncertain lines, checks against the page image.
    Accurate,
    /// Small model, one pass.
    Fast,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PageImage {
    /// As scanned.
    Original,
    /// Turned upright and straightened.
    Straight,
    /// Straightened, white paper, without the marks chosen in `Processing`.
    Clean,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Processing {
    /// Three-letter codes, e.g. ["deu", "eng"].
    pub languages: Vec<String>,
    pub accuracy: Accuracy,
    pub page: PageImage,
    /// With `PageImage::Clean`: remove fold lines.
    pub folds: bool,
    /// With `PageImage::Clean`: remove punch hole shadows and marks along the edge.
    pub holes: bool,
    /// With `PageImage::Clean`: remove dust and specks.
    pub dust: bool,
    pub drop_blank_pages: bool,
    /// Cut double pages (open books) into two.
    pub split_spreads: bool,
    /// Flatten photographed and curved pages.
    pub flatten: bool,
    /// Put the content of barcodes and QR codes into the text.
    pub barcodes: bool,
    /// Recognise PDF pages again even if they already contain text.
    pub redo_pdf_text: bool,
    /// Documents with a page below this mean certainty (percent) are held back. 0 = off.
    pub hold_below: u8,
    /// One "wrong = right" per line.
    pub corrections: String,
}

impl Default for Processing {
    fn default() -> Self {
        Processing {
            languages: vec!["deu".into(), "eng".into()],
            accuracy: Accuracy::Accurate,
            page: PageImage::Clean,
            folds: true,
            holes: true,
            dust: true,
            drop_blank_pages: true,
            split_spreads: false,
            flatten: false,
            barcodes: false,
            redo_pdf_text: false,
            hold_below: 0,
            corrections: String::new(),
        }
    }
}

// ---------------------------------------------------------------- what is written

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Format {
    Pdf,
    Docx,
    Txt,
    Html,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Pdf => "pdf",
            Format::Docx => "docx",
            Format::Txt => "txt",
            Format::Html => "html",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Pdf => "PDF",
            Format::Docx => "Word",
            Format::Txt => "Text",
            Format::Html => "HTML",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PdfSize {
    /// Sharp text over a strongly reduced picture.
    Small,
    /// JPEG pictures, at most 300 dpi.
    Balanced,
    /// Every pixel is kept.
    Lossless,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PdfOptions {
    pub size: PdfSize,
    /// Save coloured pages in shades of grey.
    pub grayscale: bool,
    /// PDF/A-2b for long-term archiving. Not possible together with a password.
    pub archive: bool,
    /// Needed to open the file. Empty: no protection.
    pub password: String,
}

impl Default for PdfOptions {
    fn default() -> Self {
        PdfOptions { size: PdfSize::Balanced, grayscale: false, archive: false, password: String::new() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Output {
    /// Stable id within the task, given by the server. A stored password follows this id
    /// when the page sends it back masked, never the position in the list.
    pub uid: String,
    pub format: Format,
    pub folder: String,
    /// File name without extension; `{name}`, `{date}` … are filled in (see naming.rs).
    pub name: String,
    pub pdf: PdfOptions,
    /// Text, Word and HTML: every line of the page stays a line of its own.
    pub line_breaks: bool,
}

impl Default for Output {
    fn default() -> Self {
        Output {
            uid: String::new(),
            format: Format::Pdf,
            folder: "/data/output".into(),
            name: "{name}".into(),
            pdf: PdfOptions::default(),
            line_breaks: false,
        }
    }
}

impl Output {
    pub fn is_pdf(&self) -> bool {
        self.format == Format::Pdf
    }
}

// ---------------------------------------------------------------- task

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub name: String,
    /// Switched on: it starts by itself.
    pub enabled: bool,
    pub input: Input,
    pub start: Start,
    pub processing: Processing,
    pub outputs: Vec<Output>,
}

impl Default for Task {
    fn default() -> Self {
        Task {
            id: String::new(),
            name: String::new(),
            enabled: false,
            input: Input::default(),
            start: Start::default(),
            processing: Processing::default(),
            outputs: vec![Output::default()],
        }
    }
}

// ---------------------------------------------------------------- secrets

/// What the web page gets instead of a stored password. Sent back unchanged it means
/// "keep the stored password".
pub const SECRET_MASK: &str = "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";

/// Only bullets, but not the whole mask: a mask partly deleted in the editor.
pub fn is_mask_fragment(s: &str) -> bool {
    !s.is_empty() && s != SECRET_MASK && s.chars().all(|c| c == '\u{2022}')
}

impl Task {
    /// For the web page: every stored password replaced by `SECRET_MASK`.
    pub fn masked(&self) -> Task {
        let mut t = self.clone();
        for o in &mut t.outputs {
            if !o.pdf.password.is_empty() {
                o.pdf.password = SECRET_MASK.into();
            }
        }
        t
    }

    /// For the task file download: passwords left out.
    pub fn without_secrets(&self) -> Task {
        let mut t = self.clone();
        for o in &mut t.outputs {
            o.pdf.password.clear();
        }
        t
    }

    /// New or imported task: a mask refers to nothing, so it becomes an empty password.
    pub fn clear_masks(&mut self) {
        for o in &mut self.outputs {
            if o.pdf.password == SECRET_MASK || is_mask_fragment(&o.pdf.password) {
                o.pdf.password.clear();
            }
        }
    }
}

/// A webhook URL may carry a token in its path or query, or a login before the host:
/// only scheme and host are shown.
pub fn mask_url(u: &str) -> String {
    let u = u.trim();
    let Some((scheme, rest)) = u.split_once("://") else { return u.to_string() };
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let (login, host) = match authority.rsplit_once('@') {
        Some((_, host)) => (format!("{SECRET_MASK}@"), host),
        None => (String::new(), authority),
    };
    let tail = if tail.len() > 1 { format!("/{SECRET_MASK}") } else { tail.to_string() };
    format!("{scheme}://{login}{host}{tail}")
}

/// Something in a task that has to be corrected before it can be saved or started.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Problem {
    /// Where, as in the JSON of the task: "input.folder", "outputs.0.name". Empty: anywhere.
    pub field: String,
    pub text: String,
}

impl Problem {
    pub fn at(field: impl Into<String>, text: impl Into<String>) -> Problem {
        Problem { field: field.into(), text: text.into() }
    }
}

impl From<String> for Problem {
    fn from(text: String) -> Self {
        Problem::at("", text)
    }
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// "de" or "en"; empty until the page is opened for the first time.
    pub language: String,
    /// Seconds a file must stay unchanged before it counts as complete.
    pub settle_secs: u64,
    /// Runs that may fail on the same file before it is set aside.
    pub attempts: u32,
    /// Documents processed at the same time.
    pub parallel: usize,
    /// Threads for the recognition (0 = automatic, see `load::threads`).
    pub cores: usize,
    /// Log files kept per task.
    pub keep_logs: usize,
    /// Optional address that receives a JSON POST when a run has finished.
    pub webhook: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { language: String::new(), settle_secs: 10, attempts: 3, parallel: 1, cores: 0, keep_logs: 50, webhook: String::new() }
    }
}

impl Settings {
    /// Values as the service uses them.
    pub fn checked(mut self) -> Settings {
        if !matches!(self.language.as_str(), "" | "de" | "en") {
            self.language.clear();
        }
        self.settle_secs = self.settle_secs.clamp(1, 3600);
        self.attempts = self.attempts.clamp(1, 100);
        self.parallel = self.parallel.clamp(1, 16);
        self.cores = self.cores.min(256);
        self.keep_logs = self.keep_logs.clamp(1, 10_000);
        self.webhook = self.webhook.trim().to_string();
        self
    }

    /// For the web page: the webhook path (which may hold a token) masked.
    pub fn masked(&self) -> Settings {
        Settings { webhook: mask_url(&self.webhook), ..self.clone() }
    }
}

// ---------------------------------------------------------------- runtime state

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RunResult {
    Ok,
    OkWithWarnings,
    OkWithErrors,
    /// Documents were held back, a person decides about them.
    Review,
    Failed,
    Canceled,
    NothingDone,
}

impl RunResult {
    pub fn text(self) -> String {
        match self {
            RunResult::Ok => tr!("Finished", "Fertig"),
            RunResult::OkWithWarnings => tr!("Finished with warnings", "Fertig, mit Warnungen"),
            RunResult::OkWithErrors => tr!("Finished, some documents failed", "Fertig, einzelne Dokumente sind fehlgeschlagen"),
            RunResult::Review => tr!("Finished, documents are waiting for your decision", "Fertig, Dokumente warten auf deine Entscheidung"),
            RunResult::Failed => tr!("Failed", "Fehlgeschlagen"),
            RunResult::Canceled => tr!("Stopped", "Angehalten"),
            RunResult::NothingDone => tr!("No new files", "Keine neuen Dateien"),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TaskState {
    /// Last number used for `{number}` in file names.
    pub counter: i64,
    pub last_run_start: Option<String>,
    pub last_run_result: Option<RunResult>,
    pub last_run_files: usize,
    pub last_run_pages: usize,
    pub last_log: Option<String>,
    /// The start by the schedule that is waited for (seconds since 1970). If it has passed
    /// when the service starts, it was missed and is made up for.
    pub next_start: Option<i64>,
    /// Only read from the state.json of old versions. The keys of processed files are kept in
    /// the SQLite database.
    #[serde(skip_serializing)]
    pub processed: Vec<String>,
    /// Input files that failed, by key "path|size|mtime". Entries disappear once the file
    /// is gone or has changed.
    pub held_files: HashMap<String, HeldFile>,
}

/// Keys "path|size|mtime" of input files already processed. In-memory copy of the SQLite
/// index; also reads the JSON arrays of older versions.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct ProcessedList(indexmap::IndexSet<String>);

impl ProcessedList {
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.iter()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.contains(key)
    }

    /// A key already in the list keeps its place.
    pub fn insert(&mut self, key: String) -> bool {
        self.0.insert(key)
    }

    /// Entries of an older list (e.g. from an old state.json) after the current ones.
    pub fn absorb(&mut self, older: impl IntoIterator<Item = String>) {
        self.0.extend(older);
    }
}

/// An input file that could not be processed (or whose original could not be moved).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HeldFile {
    /// Failed runs so far.
    pub attempts: u32,
    /// Not picked up again until the file changes.
    pub hold: bool,
    /// Why, in plain words.
    pub reason: String,
    /// Held back because it was read with too little certainty.
    pub uncertain: bool,
    /// "Save anyway": a person has accepted the low certainty.
    pub accepted: bool,
    /// The results are saved, only the original could not be moved or deleted.
    pub done: bool,
    /// Not there at the last look, while the whole folder was empty: perhaps a share that is
    /// not connected. Remembered, but not shown.
    pub missing: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_tokens_and_logins_are_hidden() {
        let m = SECRET_MASK;
        assert_eq!(mask_url("http://ha:8123/api/webhook/abc"), format!("http://ha:8123/{m}"));
        assert_eq!(mask_url("https://user:pw@host/hook?t=1"), format!("https://{m}@host/{m}"));
        assert_eq!(mask_url("http://user:pw@host"), format!("http://{m}@host"));
        assert_eq!(mask_url("http://host/"), "http://host/");
        assert_eq!(mask_url("http://host"), "http://host");
        assert_eq!(mask_url(""), "");
    }

    #[test]
    fn passwords_never_leave_in_plain_text() {
        let mut t = Task::default();
        t.outputs[0].pdf.password = "secret".into();
        assert_eq!(t.masked().outputs[0].pdf.password, SECRET_MASK);
        assert!(t.without_secrets().outputs[0].pdf.password.is_empty());
        let mut shown = t.masked();
        shown.clear_masks();
        assert!(shown.outputs[0].pdf.password.is_empty(), "a mask is never stored as a password");
    }
}
