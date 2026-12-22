//! Which files of a folder are ready to be processed, and what happens to them afterwards.

use crate::i18n;
use crate::model::{Combine, HeldFile, Input, Originals, Problem, ProcessedList, Task};
use crate::tr;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// File types that can be read (see `engine::process_document`).
pub const INPUT_EXTS: &[&str] = &["pdf", "tif", "tiff", "jpg", "jpeg", "jpe", "jfif", "png", "bmp", "dib", "gif"];

/// A file whose end is missing gets this much time beyond the usual one: the copy may have
/// stalled. After that it is processed as it is and reported if it is damaged.
const INCOMPLETE_WAIT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug)]
pub struct InputFile {
    pub path: PathBuf,
    /// Folder relative to the watched folder (keeps the hierarchy).
    pub rel_dir: PathBuf,
    pub stem: String,
    pub ext: String,
    /// "path|size|mtime": the file in exactly this state.
    pub key: String,
}

impl InputFile {
    pub fn is_pdf(&self) -> bool {
        self.ext == "pdf"
    }

    /// Still the same file as when it was found.
    pub fn unchanged(&self) -> bool {
        unchanged(&self.path, &self.key)
    }
}

pub fn ext_of(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase()
}

fn file_key(p: &Path, meta: &std::fs::Metadata) -> String {
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).unwrap_or_default().as_nanos();
    format!("{}|{}|{}", p.display(), meta.len(), mtime)
}

fn unchanged(p: &Path, key: &str) -> bool {
    p.symlink_metadata().is_ok_and(|m| m.is_file() && file_key(p, &m) == key)
}

// ---------------------------------------------------------------- folders of a task

fn normalized(path: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in std::path::absolute(path.trim()).ok()?.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            _ => out.push(component.as_os_str()),
        }
        if let Ok(real) = out.canonicalize() {
            out = real;
        }
    }
    if cfg!(windows) {
        out = PathBuf::from(out.to_string_lossy().to_lowercase());
    }
    Some(out)
}

/// What is wrong with the folders of a task: missing, foreign or going round in circles.
/// `windows`: the service runs on Windows.
pub fn folder_problems(t: &Task, windows: bool) -> Vec<Problem> {
    let mut found = Vec::new();
    let i = &t.input;
    let mut folders = vec![("input.folder".to_string(), i.folder.trim(), true)];
    if i.originals == Originals::Move {
        folders.push(("input.doneFolder".into(), i.done_folder.trim(), true));
    }
    folders.push(("input.errorFolder".into(), i.error_folder.trim(), false));
    for (n, o) in t.outputs.iter().enumerate() {
        folders.push((format!("outputs.{n}.folder"), o.folder.trim(), true));
    }
    for (field, p, needed) in &folders {
        let b = p.as_bytes();
        if p.is_empty() {
            if *needed {
                found.push(Problem::at(field, tr!("Please enter a folder.", "Bitte einen Ordner angeben.")));
            }
        } else if !windows && (p.contains('\\') || (b.len() > 1 && b[0].is_ascii_alphabetic() && b[1] == b':')) {
            // `data\output` would be a plain file name inside the container, and the
            // results would be lost together with it.
            found.push(Problem::at(field, tr!(
                "\"{p}\" is a Windows folder. In a container, use a mounted folder such as /data/output.",
                "„{p}“ ist ein Windows-Ordner. Im Container bitte einen eingebundenen Ordner angeben, z. B. /data/output."
            )));
        }
    }
    let Some(root) = normalized(&i.folder).filter(|_| !i.folder.trim().is_empty()) else { return found };
    for (field, p, _) in folders.iter().skip(1).filter(|f| !f.1.is_empty()) {
        let Some(p) = normalized(p) else { continue };
        if !field.starts_with("outputs") {
            if p == root {
                found.push(Problem::at(field, tr!(
                    "This is the input folder itself. Please choose another one.",
                    "Das ist der Eingangsordner selbst. Bitte einen anderen wählen."
                )));
            }
            continue;
        }
        // Only a PDF would be picked up again as a new document.
        let n: usize = field.split('.').nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
        if t.outputs[n].is_pdf() && (p == root || (i.subfolders && p.starts_with(&root))) {
            found.push(Problem::at(field, tr!(
                "PDFs saved here would be picked up again as new scans. Please choose a folder outside the input folder.",
                "PDFs in diesem Ordner würden gleich wieder als neue Scans gelesen. Bitte einen Ordner außerhalb des Eingangsordners wählen."
            )));
        }
    }
    found
}

/// The folders results and originals go to, with the field each belongs to.
fn targets(t: &Task) -> Vec<(String, &Path)> {
    let mut v: Vec<_> = t.outputs.iter().enumerate().map(|(n, o)| (format!("outputs.{n}.folder"), o.folder.as_str())).collect();
    if t.input.originals == Originals::Move {
        v.push(("input.doneFolder".into(), &t.input.done_folder));
    }
    v.into_iter().map(|(field, p)| (field, Path::new(p.trim()))).filter(|(_, p)| !p.as_os_str().is_empty()).collect()
}

/// The text for a folder that should be there and is not.
pub fn no_folder(p: &Path) -> String {
    let p = p.display();
    tr!(
        "The folder {p} does not exist. Is its drive or network share connected? A new folder is created when you save the task.",
        "Den Ordner {p} gibt es nicht. Ist das Laufwerk oder die Netzwerkfreigabe verbunden? Ein neuer Ordner wird beim Speichern der Aufgabe angelegt."
    )
}

/// Folders for results and originals that are not there. A run must not create them: with a
/// share that is not connected, the results would end up in an unexpected place.
pub fn missing_folders(t: &Task) -> Vec<Problem> {
    targets(t).into_iter().filter(|(_, p)| !p.is_dir()).map(|(field, p)| Problem::at(field, no_folder(p))).collect()
}

/// Create the folders of a task that a person has just set up.
pub fn create_folders(t: &Task) -> Vec<Problem> {
    let mut all = targets(t);
    for (field, p) in [("input.folder", &t.input.folder), ("input.errorFolder", &t.input.error_folder)] {
        if !p.trim().is_empty() {
            all.push((field.into(), Path::new(p.trim())));
        }
    }
    let mut found = Vec::new();
    for (field, p) in all {
        if let Err(e) = crate::outfile::create_folders(p) {
            let p = p.display();
            found.push(Problem::at(field, tr!("The folder {p} cannot be created: {e}", "Der Ordner {p} kann nicht angelegt werden: {e}")));
        }
    }
    found
}

// ---------------------------------------------------------------- complete files

/// What the service has seen of a folder so far. A file is complete when *the service* has
/// seen it unchanged for long enough; its own time stamps say nothing, copied files often
/// keep old ones.
#[derive(Default)]
pub struct Observed(HashMap<PathBuf, Seen>);

struct Seen {
    key: String,
    since: Instant,
    not_before: Option<Instant>,
}

impl Observed {
    /// Leave a file alone for a while (after a failed attempt).
    pub fn wait(&mut self, path: &Path, time: Duration) {
        if let Some(s) = self.0.get_mut(path) {
            s.not_before = Some(Instant::now() + time);
        }
    }
}

#[derive(Default, Debug)]
pub struct Scan {
    /// Complete and not yet processed.
    pub ready: Vec<InputFile>,
    /// Still arriving, or waiting for other files of the same document.
    pub pending: usize,
    /// How many of these have failed before and wait for another try.
    pub again: usize,
    /// When the next pending file can be complete.
    pub recheck: Option<Duration>,
    /// Set aside after failures (see `HeldFile`).
    pub held: usize,
    /// Files with nothing in them.
    pub empty: usize,
    /// Files and subfolders the service may not open.
    pub unreadable: Vec<PathBuf>,
    /// Keys of all files in the folder, to forget failures of files that are gone.
    pub present: HashSet<String>,
    /// Nothing at all is in the folder. It may be the mount point of a share that is not
    /// connected.
    pub bare: bool,
}

impl Scan {
    /// Bring what is known about failed files up to date: files that are gone or have changed
    /// are forgotten. Returns whether anything changed.
    pub fn update_held(&self, held: &mut HashMap<String, HeldFile>) -> bool {
        let before = held.len();
        let mut changed = false;
        held.retain(|key, h| {
            let missing = !self.present.contains(key);
            changed |= h.missing != missing;
            h.missing = missing;
            !missing || self.bare || !self.unreadable.is_empty()
        });
        changed || held.len() < before
    }
}

enum Opened {
    Complete,
    /// The end of the file is missing.
    Partial,
    /// Another program is still writing it.
    Busy,
    Refused,
}

/// Look into the file: may it be read, is anybody writing it, does it have an end?
fn open_check(p: &Path, ext: &str) -> Opened {
    use std::io::{Read, Seek, SeekFrom};
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1 | 4); // reading and deleting: fails while somebody writes
    }
    let mut f = match options.open(p) {
        Ok(f) => f,
        Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) => return Opened::Busy,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Opened::Busy,
        Err(_) => return Opened::Refused,
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut head = Vec::new();
    let mut tail = Vec::new();
    let read = (&mut f)
        .take(8)
        .read_to_end(&mut head)
        .and_then(|_| f.seek(SeekFrom::Start(len.saturating_sub(4096))))
        .and_then(|_| f.read_to_end(&mut tail));
    if read.is_err() {
        return Opened::Busy;
    }
    let has = |mark: &[u8]| tail.windows(mark.len()).any(|w| w == mark);
    // Some files have the wrong extension, pictures are read by their content anyway.
    let kind = match head[..] {
        [b'%', b'P', b'D', b'F', ..] => "pdf",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xFF, 0xD8, ..] => "jpg",
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => "tif",
        _ => ext,
    };
    let complete = match kind {
        "pdf" => has(b"%%EOF"),
        "png" => has(b"IEND"),
        "jpg" | "jpeg" | "jpe" | "jfif" => has(&[0xFF, 0xD9]),
        // The directory of pages is often written last; the header says where it is.
        "tif" | "tiff" => {
            let at = match head[..] {
                [b'I', b'I', 42, 0, a, b, c, d] => u32::from_le_bytes([a, b, c, d]) as u64,
                [b'M', b'M', 0, 42, a, b, c, d] => u32::from_be_bytes([a, b, c, d]) as u64,
                _ => 0,
            };
            at + 2 <= len && tail.iter().any(|b| *b != 0)
        }
        _ => true,
    };
    if complete { Opened::Complete } else { Opened::Partial }
}

fn hold<'a>(held: &'a HashMap<String, HeldFile>, key: &str) -> Option<&'a HeldFile> {
    held.get(key).filter(|h| h.hold)
}

/// Look at the folder of a task. `settle`: how long a file must be seen unchanged.
pub fn scan(i: &Input, processed: &ProcessedList, held: &HashMap<String, HeldFile>, seen: &mut Observed, settle: Duration) -> Result<Scan, String> {
    let root = PathBuf::from(i.folder.trim());
    let bare = match std::fs::read_dir(&root) {
        Ok(mut entries) => entries.next().is_none(),
        Err(e) => {
            let path = root.display();
            return Err(tr!("The input folder {path} cannot be opened: {e}", "Der Eingangsordner {path} kann nicht geöffnet werden: {e}"));
        }
    };
    // The folders for finished and failed originals may lie inside: never read them back,
    // even if originals are no longer moved there. What was archived would be deleted.
    let own = std::fs::canonicalize(&root).ok();
    let skip: Vec<PathBuf> = [&i.done_folder, &i.error_folder]
        .into_iter()
        .filter(|f| !f.trim().is_empty())
        .filter_map(|f| std::fs::canonicalize(f.trim()).ok())
        .filter(|f| Some(f) != own.as_ref())
        .collect();
    let keep = |e: &walkdir::DirEntry| {
        if e.depth() == 0 || !e.file_type().is_dir() {
            return true;
        }
        // ".stfolder", "@eaDir", "$RECYCLE.BIN" and the like belong to other programs.
        if e.file_name().to_str().is_some_and(|n| n.starts_with(['.', '@', '#', '$']) || ["lost+found", "System Volume Information"].contains(&n)) {
            return false;
        }
        skip.is_empty() || std::fs::canonicalize(e.path()).map_or(true, |c| !skip.iter().any(|s| c.starts_with(s)))
    };
    let now = Instant::now();
    let mut s = Scan { bare, ..Scan::default() };
    let mut here = HashSet::new();
    // Files on hold, with their folder. They stay so unless their document has changed.
    let mut on_hold: Vec<(PathBuf, InputFile)> = Vec::new();
    // Folders of which a document must wait (one document per folder).
    let mut unfinished: BTreeSet<PathBuf> = BTreeSet::new();
    let depth = if i.subfolders { usize::MAX } else { 1 };
    let entries = walkdir::WalkDir::new(&root).max_depth(depth).sort_by_file_name().into_iter().filter_entry(keep);
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                // Something that was removed while looking is no problem.
                let gone = e.io_error().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
                if let Some(p) = e.path().filter(|_| !gone) {
                    unfinished.insert(p.strip_prefix(&root).map(Path::to_path_buf).unwrap_or_default());
                    s.unreadable.push(p.to_path_buf());
                }
                continue;
            }
        };
        let p = entry.path().to_path_buf();
        let ext = ext_of(&p);
        let name = entry.file_name().to_str().unwrap_or("");
        if !entry.file_type().is_file() || !INPUT_EXTS.contains(&ext.as_str()) || name.starts_with(['.', '~']) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let key = file_key(&p, &meta);
        // The first versions noted full seconds.
        let seconds = meta.modified().ok().and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok()).unwrap_or_default().as_secs();
        let old_key = format!("{}|{}|{seconds}", p.display(), meta.len());
        s.present.insert(key.clone());
        if held.contains_key(&old_key) {
            s.present.insert(old_key.clone());
        }
        let rel_dir = p.parent().and_then(|d| d.strip_prefix(&root).ok()).map(Path::to_path_buf).unwrap_or_default();
        let stem = p.file_stem().and_then(|n| n.to_str()).map_or_else(|| tr!("Document", "Dokument"), str::to_string);
        let on_hold_for = hold(held, &key).or_else(|| hold(held, &old_key));
        if on_hold_for.is_none() && i.originals == Originals::Keep && (processed.contains(&key) || processed.contains(&old_key)) {
            continue;
        }

        // Documents held back are observed too: released, they need not arrive again.
        here.insert(p.clone());
        let mark = seen.0.entry(p.clone()).or_insert_with(|| Seen { key: key.clone(), since: now, not_before: None });
        if mark.key != key {
            *mark = Seen { key: key.clone(), since: now, not_before: None };
        }
        if let Some(h) = on_hold_for {
            if !h.done {
                on_hold.push((rel_dir.clone(), InputFile { path: p, rel_dir, stem, ext, key }));
            } else {
                s.held += 1;
            }
            continue;
        }
        let quiet = now.duration_since(mark.since);
        let mut wait = settle.saturating_sub(quiet);
        let pause = mark.not_before.map_or(Duration::ZERO, |t| t.saturating_duration_since(now));
        wait = wait.max(pause);
        if wait.is_zero() {
            if meta.len() == 0 {
                s.empty += 1;
                unfinished.insert(rel_dir);
                continue;
            }
            wait = match open_check(&p, &ext) {
                Opened::Complete => Duration::ZERO,
                Opened::Partial => (settle + INCOMPLETE_WAIT).saturating_sub(quiet),
                Opened::Busy => Duration::from_secs(2),
                Opened::Refused => {
                    s.unreadable.push(p);
                    unfinished.insert(rel_dir);
                    continue;
                }
            };
        }
        if !wait.is_zero() {
            s.pending += 1;
            s.again += usize::from(!pause.is_zero());
            s.recheck = Some(s.recheck.map_or(wait, |r| r.min(wait)));
            unfinished.insert(rel_dir);
            continue;
        }
        s.ready.push(InputFile { path: p, rel_dir, stem, ext, key });
    }
    seen.0.retain(|p, _| here.contains(p));
    if i.combine == Combine::Folder {
        // One page was replaced or added: the whole document is tried again.
        let changed: HashSet<PathBuf> = s.ready.iter().map(|f| f.rel_dir.clone()).chain(unfinished.iter().cloned()).collect();
        let (again, still): (Vec<_>, Vec<_>) = on_hold.into_iter().partition(|(dir, _)| changed.contains(dir));
        on_hold = still;
        if !again.is_empty() {
            s.ready.extend(again.into_iter().map(|(_, f)| f));
            s.ready.sort_by(|a, b| a.path.cmp(&b.path));
        }
        let before = s.ready.len();
        s.ready.retain(|f| !unfinished.contains(&f.rel_dir));
        s.pending += before - s.ready.len();
    }
    s.held += on_hold.len();
    Ok(s)
}

// ---------------------------------------------------------------- originals

/// Move a file into the subfolder `rel_dir` of `base`, adding " (n)" when the name is taken.
fn move_into(p: &Path, base: &str, rel_dir: &Path, stem: &str, ext: &str) -> Result<PathBuf, String> {
    let base = Path::new(base.trim());
    if !base.is_dir() {
        return Err(no_folder(base));
    }
    let dir = &base.join(rel_dir);
    let (from, to) = (p.display(), dir.display());
    crate::outfile::create_folders(dir)
        .map_err(|e| tr!("The folder {to} cannot be created: {e}", "Der Ordner {to} kann nicht angelegt werden: {e}"))?;
    let name = |n: usize| match (n, ext.is_empty()) {
        (0, _) => p.file_name().map(|f| f.to_os_string()).unwrap_or_else(|| "file".into()),
        (n, true) => format!("{stem} ({n})").into(),
        (n, false) => format!("{stem} ({n}).{ext}").into(),
    };
    let free = || (0..).map(|n| dir.join(name(n))).find(|t| !t.exists()).expect("endless");
    {
        // Name chosen and taken under the same lock as new output files.
        let _commit = crate::outfile::commit_lock();
        let target = free();
        if std::fs::rename(p, &target).is_ok() {
            return Ok(target);
        }
    }
    // Another volume: copying can take a while, so look again before removing the source.
    let before = file_key(p, &p.metadata().map_err(|e| e.to_string())?);
    let target = crate::outfile::write_with(dir, free, |t| std::fs::copy(p, t).map(|_| ()).map_err(|e| e.to_string()))
        .map_err(|e| tr!("{from} could not be moved: {e}", "{from} konnte nicht verschoben werden: {e}"))?;
    if !unchanged(p, &before) {
        return Err(tr!(
            "{from} changed while it was being moved and stays where it is.",
            "{from} wurde während des Verschiebens geändert und bleibt liegen."
        ));
    }
    std::fs::remove_file(p).map_err(|e| {
        let copy = target.display();
        tr!(
            "{from} was copied to {copy}, but the original could not be deleted: {e}",
            "{from} wurde nach {copy} kopiert, das Original konnte aber nicht gelöscht werden: {e}"
        )
    })?;
    Ok(target)
}

/// Move or delete the originals of a finished document. Returns warnings and the keys of
/// the files that are still there (they must not be processed again because of that).
pub fn finish(i: &Input, files: &[InputFile]) -> (Vec<String>, Vec<String>) {
    let (mut log, mut stuck) = (Vec::new(), Vec::new());
    if i.originals == Originals::Keep {
        return (log, stuck);
    }
    for f in files {
        let path = f.path.display();
        let done = if !f.unchanged() {
            Err(tr!(
                "{path} was replaced or changed meanwhile and stays where it is.",
                "{path} wurde inzwischen ersetzt oder geändert und bleibt liegen."
            ))
        } else if i.originals == Originals::Delete {
            std::fs::remove_file(&f.path)
                .map_err(|e| tr!("{path} could not be deleted: {e}", "{path} konnte nicht gelöscht werden: {e}"))
        } else {
            move_into(&f.path, &i.done_folder, &f.rel_dir, &f.stem, &f.ext).map(|_| ())
        };
        if let Err(e) = done {
            log.push(i18n::warning(e));
            stuck.push(f.key.clone());
        }
    }
    (log, stuck)
}

/// Move originals that keep failing into the error folder. Returns log lines and the keys
/// of the files that were moved; without an error folder nothing is moved.
pub fn set_aside(i: &Input, files: &[InputFile]) -> (Vec<String>, Vec<String>) {
    let (mut log, mut moved) = (Vec::new(), Vec::new());
    if i.error_folder.trim().is_empty() {
        return (log, moved);
    }
    for f in files {
        let path = f.path.display();
        if !f.unchanged() {
            log.push(i18n::warning(tr!("{path} was changed meanwhile.", "{path} wurde inzwischen geändert.")));
            continue;
        }
        match move_into(&f.path, &i.error_folder, &f.rel_dir, &f.stem, &f.ext) {
            Ok(t) => {
                let to = t.display();
                log.push(tr!(
                    "{path} was moved to the folder for failed files: {to}",
                    "{path} wurde in den Ordner für fehlgeschlagene Dateien verschoben: {to}"
                ));
                moved.push(f.key.clone());
            }
            Err(e) => log.push(i18n::warning(e)),
        }
    }
    (log, moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Format, Output};

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ocr-hotfolder-test-sources-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn input(folder: &Path) -> Input {
        Input {
            folder: folder.display().to_string(),
            originals: Originals::Keep,
            done_folder: String::new(),
            error_folder: String::new(),
            ..Input::default()
        }
    }

    fn look(i: &Input, held: &HashMap<String, HeldFile>) -> Scan {
        scan(i, &ProcessedList::default(), held, &mut Observed::default(), Duration::ZERO).unwrap()
    }

    const PDF: &str = "%PDF-1.7 … %%EOF";

    #[test]
    fn folders_are_checked_with_their_field() {
        let d = temp_dir("folders");
        let mut t = Task::default();
        let fields = |t: &Task, windows| folder_problems(t, windows).into_iter().map(|p| p.field).collect::<Vec<_>>();
        t.input = input(&d.join("in"));
        t.outputs[0].folder = d.join("out").display().to_string();
        assert!(fields(&t, true).is_empty());
        // The case that once lost results: the output was a Windows path in a container.
        t.input.folder = "/data/input".into();
        t.outputs[0].folder = "data\\output".into();
        assert_eq!(fields(&t, false), ["outputs.0.folder"]);
        t.outputs[0].folder = String::new();
        t.input.originals = Originals::Move;
        assert_eq!(fields(&t, false), ["input.doneFolder", "outputs.0.folder"]);

        // Going round in circles.
        t.input = input(&d);
        t.input.error_folder = format!("{}/", d.display());
        t.outputs = vec![Output { folder: d.join("x").join("..").display().to_string(), ..Output::default() }];
        assert_eq!(fields(&t, true), ["input.errorFolder", "outputs.0.folder"]);
        t.input.error_folder.clear();
        t.outputs[0].folder = d.join("nested").display().to_string();
        assert!(fields(&t, true).is_empty());
        t.input.subfolders = true;
        assert_eq!(fields(&t, true), ["outputs.0.folder"]);
        t.outputs[0].format = Format::Txt;
        assert!(fields(&t, true).is_empty(), "text files are never read back");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_must_be_seen_unchanged() {
        let d = temp_dir("settle");
        let (i, held, list) = (input(&d), HashMap::new(), ProcessedList::default());
        let settle = Duration::from_millis(300);
        let p = d.join("scan.pdf");
        std::fs::write(&p, PDF).unwrap();
        // Copied with an old time stamp: that says nothing about the copy.
        let old = SystemTime::now() - Duration::from_secs(86_400);
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
        let mut seen = Observed::default();
        let s = scan(&i, &list, &held, &mut seen, settle).unwrap();
        assert_eq!((s.ready.len(), s.pending), (0, 1));
        assert!(s.recheck.unwrap() <= settle);
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(&p, format!("{PDF} more %%EOF")).unwrap();
        assert_eq!(scan(&i, &list, &held, &mut seen, settle).unwrap().pending, 1);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(scan(&i, &list, &held, &mut seen, settle).unwrap().pending, 1, "the time starts again");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(scan(&i, &list, &held, &mut seen, settle).unwrap().ready.len(), 1);
        // After a failed attempt it is left alone for a while.
        seen.wait(&p, Duration::from_secs(60));
        let s = scan(&i, &list, &held, &mut seen, settle).unwrap();
        assert!(s.ready.is_empty() && s.recheck.unwrap() > Duration::from_secs(50));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn half_written_and_empty_files_wait() {
        let d = temp_dir("partial");
        std::fs::write(d.join("half.pdf"), "%PDF-1.7 half of it").unwrap();
        std::fs::write(d.join("zeros.tif"), [b"II*\0\x08\0\0\0".as_slice(), &[0; 9000]].concat()).unwrap();
        std::fs::write(d.join("empty.png"), "").unwrap();
        std::fs::write(d.join("good.jpg"), [0xFF, 0xD8, 1, 2, 0xFF, 0xD9]).unwrap();
        std::fs::write(d.join("really a jpeg.png"), [0xFF, 0xD8, 1, 2, 0xFF, 0xD9]).unwrap();
        for other in [".hidden.pdf", "~lock.pdf", "upload.pdf.part", "notes.docx"] {
            std::fs::write(d.join(other), PDF).unwrap();
        }
        let s = look(&input(&d), &HashMap::new());
        assert_eq!(s.ready.iter().map(|f| f.stem.as_str()).collect::<Vec<_>>(), ["good", "really a jpeg"]);
        assert_eq!((s.pending, s.empty, s.present.len()), (2, 1, 5));
        assert!(s.recheck.unwrap() > Duration::from_secs(100), "a copy that stalled gets more time");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    #[cfg(windows)]
    fn a_file_open_for_writing_waits() {
        let d = temp_dir("busy");
        let p = d.join("a.pdf");
        std::fs::write(&p, PDF).unwrap();
        let writer = std::fs::File::options().append(true).open(&p).unwrap();
        assert_eq!(look(&input(&d), &HashMap::new()).pending, 1);
        drop(writer);
        assert_eq!(look(&input(&d), &HashMap::new()).ready.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_waits_for_its_last_page() {
        let d = temp_dir("group");
        for (dir, name, text) in [("a", "1.pdf", PDF), ("a", "2.pdf", "%PDF half"), ("b", "1.pdf", PDF)] {
            std::fs::create_dir_all(d.join(dir)).unwrap();
            std::fs::write(d.join(dir).join(name), text).unwrap();
        }
        let mut i = input(&d);
        i.subfolders = true;
        assert_eq!(look(&i, &HashMap::new()).ready.len(), 2);
        i.combine = Combine::Folder;
        let s = look(&i, &HashMap::new());
        assert_eq!((s.ready.len(), s.pending), (1, 2));
        assert_eq!(s.ready[0].rel_dir, Path::new("b"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn held_files_are_skipped_until_they_change() {
        let d = temp_dir("held");
        std::fs::write(d.join("a.pdf"), PDF).unwrap();
        std::fs::write(d.join("b.pdf"), PDF).unwrap();
        let i = input(&d);
        let s = look(&i, &HashMap::new());
        assert_eq!((s.ready.len(), s.present.len()), (2, 2));
        let key = s.ready[0].key.clone();
        let mut held = HashMap::from([(key.clone(), HeldFile { attempts: 3, hold: true, ..Default::default() })]);
        let s = look(&i, &held);
        assert_eq!((s.ready.len(), s.held), (1, 1));
        assert!(s.present.contains(&key), "a held file still counts as present");
        held.get_mut(&key).unwrap().hold = false;
        assert_eq!(look(&i, &held).ready.len(), 2, "only being retried");
        held.get_mut(&key).unwrap().hold = true;
        std::fs::write(d.join("a.pdf"), format!("{PDF} new %%EOF")).unwrap();
        let s = look(&i, &held);
        assert!(s.ready.len() == 2 && !s.present.contains(&key), "replaced by another file");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn originals_are_moved_but_never_a_replacement() {
        let d = temp_dir("originals");
        let folder = d.join("in");
        for sub in ["sub", "done", "failed"] {
            std::fs::create_dir_all(folder.join(sub)).unwrap();
        }
        std::fs::write(folder.join("sub").join("a.pdf"), PDF).unwrap();
        std::fs::write(folder.join("b.pdf"), PDF).unwrap();
        let mut i = input(&folder);
        i.subfolders = true;
        i.originals = Originals::Move;
        // Inside the watched folder, and not read back.
        i.done_folder = folder.join("done").display().to_string();
        i.error_folder = folder.join("failed").display().to_string();
        let s = look(&i, &HashMap::new());
        assert_eq!(s.ready.len(), 2);
        std::fs::write(folder.join("b.pdf"), "replaced").unwrap();
        let (log, stuck) = finish(&i, &s.ready);
        assert!(log.len() == 1 && i18n::is_problem(&log[0]) && stuck.len() == 1);
        assert_eq!(std::fs::read_to_string(folder.join("b.pdf")).unwrap(), "replaced");
        assert!(folder.join("done").join("sub").join("a.pdf").exists());

        std::fs::write(folder.join("b.pdf"), PDF).unwrap();
        let s = look(&i, &HashMap::new());
        assert_eq!(s.ready.len(), 1);
        assert_eq!(set_aside(&i, &s.ready).1.len(), 1);
        assert!(folder.join("failed").join("b.pdf").exists());
        assert!(look(&i, &HashMap::new()).ready.is_empty());
        i.error_folder.clear();
        assert!(set_aside(&i, &s.ready).1.is_empty(), "nowhere to put them");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn move_into_never_overwrites() {
        let d = temp_dir("move");
        let target = d.join("target");
        std::fs::create_dir_all(&target).unwrap();
        for name in ["scan.tif", "readme"] {
            std::fs::write(target.join(name), "old").unwrap();
            std::fs::write(d.join(name), "new").unwrap();
        }
        let base = target.display().to_string();
        let a = move_into(&d.join("scan.tif"), &base, Path::new(""), "scan", "tif").unwrap();
        let b = move_into(&d.join("readme"), &base, Path::new(""), "readme", "").unwrap();
        assert_eq!(a.file_name().unwrap(), "scan (1).tif");
        assert_eq!(b.file_name().unwrap(), "readme (1)");
        assert_eq!(std::fs::read_to_string(target.join("scan.tif")).unwrap(), "old");
        // A share that is not connected: nothing is created in its place.
        std::fs::write(d.join("c.pdf"), PDF).unwrap();
        let gone = d.join("share");
        assert!(move_into(&d.join("c.pdf"), &gone.display().to_string(), Path::new("sub"), "c", "pdf").is_err());
        assert!(d.join("c.pdf").exists() && !gone.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The task used to move its originals into a subfolder and was then changed to delete
    /// them: the archive must not be read (and deleted) as if it were new.
    #[test]
    fn folders_for_originals_are_never_read() {
        let d = temp_dir("archive");
        for sub in ["done", "failed", "@eaDir", "new"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
            std::fs::write(d.join(sub).join("a.pdf"), PDF).unwrap();
        }
        let mut i = input(&d);
        i.subfolders = true;
        i.done_folder = d.join("done").display().to_string();
        i.error_folder = d.join("failed").display().to_string();
        for originals in [Originals::Move, Originals::Delete, Originals::Keep] {
            i.originals = originals;
            let s = look(&i, &HashMap::new());
            assert_eq!(s.ready.iter().map(|f| f.rel_dir.as_path()).collect::<Vec<_>>(), [Path::new("new")]);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn failed_files_are_remembered_while_the_folder_is_empty() {
        let d = temp_dir("bare");
        for name in ["a.pdf", "b.pdf"] {
            std::fs::write(d.join(name), PDF).unwrap();
        }
        let i = input(&d);
        let key = look(&i, &HashMap::new()).ready[0].key.clone();
        let mut held = HashMap::from([(key.clone(), HeldFile { hold: true, ..Default::default() })]);
        let away = d.with_extension("away");
        std::fs::create_dir_all(&away).unwrap();
        let shift = |from: &Path, to: &Path, names: &[&str]| names.iter().for_each(|n| std::fs::rename(from.join(n), to.join(n)).unwrap());
        shift(&d, &away, &["a.pdf", "b.pdf"]);
        assert!(look(&i, &held).update_held(&mut held) && held[&key].missing, "perhaps the share is not connected");
        shift(&away, &d, &["a.pdf", "b.pdf"]);
        let s = look(&i, &held);
        assert!(s.update_held(&mut held) && !held[&key].missing && s.held == 1);
        shift(&d, &away, &["a.pdf"]);
        assert!(look(&i, &held).update_held(&mut held) && held.is_empty(), "really gone");
        let _ = (std::fs::remove_dir_all(&d), std::fs::remove_dir_all(&away));
    }

    #[test]
    fn a_new_page_brings_back_the_whole_folder() {
        let d = temp_dir("folder-again");
        std::fs::create_dir_all(d.join("book")).unwrap();
        for name in ["1.pdf", "2.pdf"] {
            std::fs::write(d.join("book").join(name), PDF).unwrap();
        }
        let mut i = input(&d);
        (i.subfolders, i.combine) = (true, Combine::Folder);
        let files = look(&i, &HashMap::new()).ready;
        let held: HashMap<_, _> = files.iter().map(|f| (f.key.clone(), HeldFile { hold: true, ..Default::default() })).collect();
        let s = look(&i, &held);
        assert_eq!((s.ready.len(), s.held), (0, 2));
        std::fs::write(d.join("book").join("2.pdf"), format!("{PDF} scanned again %%EOF")).unwrap();
        let s = look(&i, &held);
        assert_eq!(s.ready.iter().map(|f| f.stem.as_str()).collect::<Vec<_>>(), ["1", "2"]);
        // A page that is still empty: the document waits for it.
        std::fs::write(d.join("book").join("3.pdf"), "").unwrap();
        assert!(look(&i, &held).ready.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        let d = temp_dir("missing");
        let none = HashMap::new();
        assert!(scan(&input(&d.join("no")), &ProcessedList::default(), &none, &mut Observed::default(), Duration::ZERO).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
