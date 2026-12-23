//! Task manager: keeps the tasks and settings, notices new files, starts runs by itself,
//! by schedule or by hand and limits how much happens at once.
//!
//! `files` reads and writes the JSON files, `run` works through a folder, `single` handles
//! files sent from the web page.

mod files;
mod run;
mod single;
#[cfg(test)]
mod tests;

use crate::model::*;
use crate::sources::{self, Observed, Scan};
use crate::{engine, i18n, naming, schedule, tr, watch};
use chrono::{DateTime, Local};
use serde::Serialize;
use single::Job;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A folder is looked at when the system reports a change. Network shares and some mounts
/// report nothing, so it is also looked at this often.
const LOOK_EVERY: Duration = Duration::from_secs(30);

/// Something the page tells the person once.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    /// Running number: the page shows what is newer than the last one it has seen.
    pub id: u64,
    pub time: String,
    pub task: String,
    pub text: String,
    /// ok | warn | error | info
    pub level: &'static str,
}

/// What the service knows about the input folder of a task.
#[derive(Default)]
struct Watcher {
    /// The folder this is about, and whether with its subfolders.
    of: (String, bool),
    changes: Option<watch::Folder>,
    seen: Observed,
}

impl Watcher {
    /// The system has reported a change since the last call.
    fn changed(&mut self) -> bool {
        match self.changes.as_mut().map(|f| f.changed()) {
            Some(Some(changed)) => changed,
            // The folder was removed or replaced.
            Some(None) => {
                self.changes = None;
                true
            }
            None => false,
        }
    }

    /// Look at the folder. Blocks as long as the file system does.
    fn look(&mut self, i: &Input, processed: &ProcessedList, held: &HashMap<String, HeldFile>, settle: Duration) -> Result<Scan, String> {
        let of = (i.folder.trim().to_string(), i.subfolders);
        if self.of != of {
            *self = Watcher { of, ..Default::default() };
        }
        // Watch first, so that nothing that arrives while looking is missed.
        if self.changes.is_none() {
            self.changes = watch::Folder::open(Path::new(&self.of.0), i.subfolders);
        }
        sources::scan(i, processed, held, &mut self.seen, settle)
    }
}

type Doc = Option<(usize, usize, Arc<engine::Progress>)>;

#[derive(Default)]
struct Runtime {
    next_run: Option<DateTime<Local>>,
    queued: bool,
    running: bool,
    cancel: Arc<AtomicBool>,
    /// Started by hand, independent of the schedule.
    manual: bool,
    /// Ended by a person, not by the end of the service.
    ended: bool,
    started: Option<Instant>,
    /// What the run is doing while it is not working on a document.
    stage: String,
    /// The document being worked on: (index, count, its progress).
    doc: Doc,

    watcher: Arc<Mutex<Watcher>>,
    looking: bool,
    /// When to look at the folder again (`None`: at once), and not before when.
    look_at: Option<Instant>,
    not_before: Option<Instant>,
    /// Files that are not complete yet.
    pending: usize,
    again: usize,
    /// What is wrong with the folder.
    trouble: Option<String>,
}

/// Share done in percent, seconds so far, seconds still expected.
fn progress(started: Option<Instant>, doc: &Doc) -> (f32, u64, Option<u64>) {
    let elapsed = started.map_or(0.0, |t| t.elapsed().as_secs_f32());
    let done = doc.as_ref().map_or(0.0, |(i, n, p)| (*i as f32 + p.get().0) / (*n).max(1) as f32);
    // The remaining time is only estimated once a little is done (early stages are uneven).
    let left = (done >= 0.04 && elapsed >= 2.0).then(|| (elapsed / done * (1.0 - done)).round() as u64);
    ((done * 100.0).clamp(0.0, 100.0), elapsed as u64, left)
}

struct Inner {
    tasks: Vec<Task>,
    settings: Settings,
    states: HashMap<String, TaskState>,
    /// In-memory index of processed files, loaded from SQLite.
    processed: HashMap<String, Arc<ProcessedList>>,
    /// What changed since the files were last written.
    dirty: Dirty,
    rt: HashMap<String, Runtime>,
    queue: VecDeque<String>,
    notices: VecDeque<Notice>,
    notice_id: u64,
}

impl Inner {
    /// What was planned before a task was changed or switched is not made up for.
    fn forget_start(&mut self, id: &str) {
        if let Some(s) = self.states.get_mut(id) {
            self.dirty.state |= s.next_start.take().is_some();
        }
    }

    fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    fn notice(&mut self, task: &str, text: String, level: &'static str) {
        self.notice_id += 1;
        self.notices.push_back(Notice { id: self.notice_id, time: ts(), task: task.to_string(), text, level });
        while self.notices.len() > 50 {
            self.notices.pop_front();
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Dirty {
    tasks: bool,
    settings: bool,
    state: bool,
}

pub struct Manager {
    pub data_dir: PathBuf,
    inner: Mutex<Inner>,
    /// Keeps writes in the order of their snapshots (they are made outside `inner`).
    save_lock: Mutex<()>,
    pub journal: crate::journal::Journal,
    db_error: Mutex<Option<String>>,
    jobs: Mutex<VecDeque<Job>>,
    /// Set when the service is shutting down: nothing new starts, running documents finish.
    stopping: AtomicBool,
    /// The last run ended in the middle of a document (crash, power loss): nothing starts by
    /// itself until `resume`, so a load that brought the computer down does not come back at once.
    paused: AtomicBool,
    /// Uploads left by the previous run of the service, not yet continued.
    left_uploads: Mutex<VecDeque<crate::journal::Upload>>,
    /// Single files processed from the web page right now.
    active_jobs: AtomicUsize,
    /// Cancel flags of those single files (set shortly before a shutdown deadline).
    job_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Documents processed at the same time, by tasks and single files together (FIFO).
    doc_slots: Arc<tokio::sync::Semaphore>,
    /// How many permits `doc_slots` stands for now (it follows the settings).
    doc_slot_count: Mutex<usize>,
    /// What was found while loading (damaged files, tasks of an older version).
    warnings: Vec<String>,
}

/// A task as the page shows it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    pub task: Task,
    pub running: bool,
    /// Waiting for its turn.
    pub queued: bool,
    /// The current run was started by hand.
    pub manual: bool,
    pub next_run: Option<String>,
    pub percent: f32,
    pub elapsed: u64,
    pub left: Option<u64>,
    pub stage: String,
    /// Files in the folder that are not complete yet.
    pub pending: usize,
    /// How many of these wait for another try after a failure.
    pub again: usize,
    pub trouble: Option<String>,
    pub last: Option<LastRun>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    pub start: Option<String>,
    pub result: RunResult,
    pub text: String,
    pub files: usize,
    pub pages: usize,
}

/// A document waiting for a decision.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldView {
    pub id: String,
    pub task: String,
    pub key: String,
    /// Name of the file, or of the folder if its files are one document.
    pub name: String,
    pub path: String,
    pub reason: String,
    /// It can be saved as it is ("Save anyway").
    pub uncertain: bool,
}

fn paused_text() -> String {
    tr!(
        "Processing is paused: the last run broke off in the middle of a document (crash or power failure). Nothing starts by itself until you continue.",
        "Die Verarbeitung ist angehalten: Der letzte Lauf brach mitten in einem Dokument ab (Absturz oder Stromausfall). Bis zum Fortsetzen startet nichts von allein."
    )
}

fn stopping_text() -> String {
    tr!("The service is shutting down.", "Der Dienst wird gerade beendet.")
}

fn not_found() -> String {
    tr!("This task no longer exists.", "Diese Aufgabe gibt es nicht mehr.")
}

fn running_text() -> String {
    tr!("The task is running right now. Please stop it first.", "Die Aufgabe läuft gerade. Bitte erst anhalten.")
}

pub fn new_id() -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!("t{}{}", Local::now().format("%Y%m%d%H%M%S%3f"), N.fetch_add(1, Ordering::Relaxed))
}

pub fn ts() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// The file a key ("path|size|mtime") stands for.
fn path_of(key: &str) -> PathBuf {
    PathBuf::from(key.rsplitn(3, '|').nth(2).unwrap_or(key))
}

/// Put the stored passwords back where the editor sent `SECRET_MASK`. Outputs are matched by
/// their uid, never by position (they can be removed in the editor).
fn restore_secrets(t: &mut Task, stored: Option<&Task>) -> Vec<Problem> {
    let mut found = Vec::new();
    for (i, o) in t.outputs.iter_mut().enumerate() {
        let field = format!("outputs.{i}.pdf.password");
        if o.pdf.password == SECRET_MASK {
            let old = stored.and_then(|s| s.outputs.iter().find(|x| !o.uid.is_empty() && x.uid == o.uid));
            o.pdf.password = old.map(|x| x.pdf.password.clone()).unwrap_or_default();
            if o.pdf.password.is_empty() {
                found.push(Problem::at(
                    field,
                    tr!("No password is stored any more. Please enter it again.", "Es ist kein Kennwort mehr gespeichert. Bitte neu eingeben."),
                ));
            }
        } else if is_mask_fragment(&o.pdf.password) {
            found.push(Problem::at(
                field,
                tr!(
                    "The stored password was only partly deleted. Please clear the field or enter a new one.",
                    "Das gespeicherte Kennwort wurde nur teilweise gelöscht. Bitte das Feld ganz leeren oder ein neues eingeben."
                ),
            ));
        }
    }
    found
}

/// Give every output a uid that is unique within its task.
fn assign_uids(t: &mut Task) {
    let mut seen = HashSet::new();
    for o in &mut t.outputs {
        if o.uid.is_empty() || !seen.insert(o.uid.clone()) {
            o.uid = new_id().replacen('t', "s", 1);
            seen.insert(o.uid.clone());
        }
    }
}

/// A new task with folders below `/scans`, where the containers have the scans, or below the
/// data folder.
pub fn new_task(dir: &Path) -> Task {
    let scans = Path::new("/scans");
    let dir = if cfg!(unix) && scans.is_dir() { scans } else { dir };
    let folder = |name: &str| dir.join(name).display().to_string();
    let mut t = Task::default();
    t.input.folder = folder("input");
    t.input.done_folder = folder("processed");
    t.input.error_folder = folder("failed");
    t.outputs[0].folder = folder("output");
    t
}

/// The task a new installation starts with.
fn first_task(dir: &Path) -> Task {
    let t = Task { id: new_id(), name: tr!("My scans", "Meine Scans"), ..new_task(dir) };
    // Elsewhere nothing appears before a person has saved the task.
    if Path::new(&t.input.folder).starts_with(dir) {
        let _ = sources::create_folders(&t);
    }
    t
}

impl Manager {
    /// Load tasks, settings and states. Damaged files are copied aside and reported
    /// (see `warnings`); fails only when such a copy cannot be made.
    pub fn load(data_dir: PathBuf) -> Result<Arc<Manager>, String> {
        std::fs::create_dir_all(data_dir.join("logs")).map_err(|e| {
            let dir = data_dir.display();
            tr!("the data folder {dir} cannot be written: {e}", "in den Datenordner {dir} kann nicht geschrieben werden: {e}")
        })?;
        // Paths shown in the page and stored in tasks should not depend on where the service
        // was started.
        let data_dir = std::path::absolute(&data_dir).unwrap_or(data_dir);
        let files::Stored { settings, mut tasks, mut states, mut lists, mut warnings, switched_off } = files::load(&data_dir, || first_task(&data_dir))?;
        let database = |e: rusqlite::Error| tr!("the database history.sqlite3 cannot be read: {e}", "die Datenbank history.sqlite3 kann nicht gelesen werden: {e}");
        // Tasks rescued twice (or edited by hand) must not share an id.
        let mut ids = HashSet::new();
        for t in &mut tasks {
            if t.id.is_empty() || !ids.insert(t.id.clone()) {
                t.id = new_id();
                ids.insert(t.id.clone());
            }
            assign_uids(t);
            lists.entry(t.id.clone()).or_default();
        }
        let journal = crate::journal::Journal::open(&data_dir).map_err(database)?;
        let left_uploads = journal.uploads().map_err(database)?;
        let mut crashed = left_uploads.iter().any(|u| u.started);
        let mut rt = HashMap::new();
        let mut queue = VecDeque::new();
        let mut dropped = Vec::new();
        let mut processed = lists.into_iter().map(|(id, l)| (id, Arc::new(l))).collect();
        for (id, manual, unclear) in journal.restore(&mut processed, &mut states, &ids).map_err(database)? {
            if unclear > 0 {
                crashed = true;
                let name = tasks.iter().find(|t| t.id == id).map(|t| t.name.as_str()).unwrap_or("");
                warnings.push(tr!(
                    "\"{name}\" was interrupted. Files held back because of that: {unclear}. Their results may already have been saved.",
                    "„{name}“ wurde unterbrochen. Deshalb zurückgestellte Dateien: {unclear}. Ihre Ergebnisse sind vielleicht schon gespeichert."
                ));
            }
            // The run of a task that has been switched off since is not continued.
            if switched_off.contains(&id) || !manual && !tasks.iter().any(|t| t.id == id && t.enabled) {
                dropped.push(id);
                continue;
            }
            rt.insert(id.clone(), Runtime { queued: true, manual, ..Default::default() });
            queue.push_back(id);
        }
        // Ended on purpose in the middle of a document (update, Ctrl+C): no reason to wait.
        crashed &= !journal.take_stopped().map_err(database)?;
        let slots = settings.parallel;
        let dirty = Dirty { tasks: true, settings: true, state: true };
        let m = Arc::new(Manager {
            journal,
            left_uploads: Mutex::new(left_uploads.into()),
            db_error: Mutex::new(None),
            data_dir,
            inner: Mutex::new(Inner { tasks, settings, states, processed, dirty, rt, queue, notices: VecDeque::new(), notice_id: 0 }),
            save_lock: Mutex::new(()),
            jobs: Mutex::new(VecDeque::new()),
            stopping: AtomicBool::new(false),
            // HF_AUTO_RESUME=1: servers that nobody watches go on by themselves.
            paused: AtomicBool::new(crashed && !std::env::var("HF_AUTO_RESUME").is_ok_and(|v| v == "1")),
            active_jobs: AtomicUsize::new(0),
            job_cancels: Mutex::new(HashMap::new()),
            doc_slots: Arc::new(tokio::sync::Semaphore::new(slots)),
            doc_slot_count: Mutex::new(slots),
            warnings,
        });
        if m.save_checked().is_ok() {
            dropped.iter().for_each(|id| drop(m.db(m.journal.finish(id))));
        }
        Ok(m)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    // ------------------------------------------------------------ storage

    /// Return a visible error if the configuration is not durable.
    pub fn storage(&self) -> Result<(), String> {
        if self.lock().dirty != Dirty::default() {
            return Err(tr!(
                "Changes could not be saved to the data folder. Please check its permissions and the free space.",
                "Änderungen konnten nicht im Datenordner gespeichert werden. Bitte Schreibrechte und freien Platz prüfen."
            ));
        }
        Ok(())
    }

    fn db(&self, result: rusqlite::Result<()>) -> Result<(), String> {
        result.map_err(|e| {
            let text = tr!(
                "The database cannot be written: {e}. Processing has stopped. Please check the free space and restart the service.",
                "In die Datenbank kann nicht geschrieben werden: {e}. Die Verarbeitung steht. Bitte freien Platz prüfen und den Dienst neu starten."
            );
            *self.db_error.lock().unwrap() = Some(text.clone());
            text
        })
    }

    /// Write what changed. The snapshot is taken under `inner`, the files are written after
    /// it is released. What fails to be written is tried again next time.
    pub fn save(&self) {
        let _order = self.save_lock.lock().unwrap();
        let (tasks, settings, states) = {
            let mut g = self.lock();
            let d = std::mem::take(&mut g.dirty);
            (d.tasks.then(|| g.tasks.clone()), d.settings.then(|| g.settings.clone()), d.state.then(|| g.states.clone()))
        };
        let dir = &self.data_dir;
        let failed = Dirty {
            state: states.is_some_and(|s| !files::write(&dir.join("state.json"), &s)),
            tasks: tasks.is_some_and(|t| !files::write(&dir.join("tasks.json"), &t)),
            settings: settings.is_some_and(|s| !files::write(&dir.join("settings.json"), &s)),
        };
        let mut g = self.lock();
        g.dirty.tasks |= failed.tasks;
        g.dirty.settings |= failed.settings;
        g.dirty.state |= failed.state;
    }

    fn save_checked(&self) -> Result<(), String> {
        self.save();
        self.storage()
    }

    /// Everything that needs a banner on the page.
    pub fn warnings(&self) -> Vec<String> {
        let mut w = self.warnings.clone();
        w.extend(self.db_error.lock().unwrap().clone());
        w.extend(self.storage().err());
        w
    }

    // ------------------------------------------------------------ settings

    pub fn settings(&self) -> Settings {
        self.lock().settings.clone()
    }

    pub fn set_settings(&self, s: Settings) -> Result<(), String> {
        let s = s.checked();
        i18n::set(&s.language);
        self.resize_doc_slots(s.parallel);
        {
            let mut g = self.lock();
            g.settings = s;
            g.dirty.settings = true;
        }
        self.save_checked()
    }

    /// The page is opened for the first time: the browser decides the language.
    pub fn first_language(&self, accept: &str) {
        {
            let mut g = self.lock();
            if !g.settings.language.is_empty() {
                return;
            }
            g.settings.language = i18n::preferred(accept).into();
            i18n::set(&g.settings.language);
            g.dirty.settings = true;
        }
        self.save();
    }

    /// Let `n` documents be processed at the same time. A smaller number takes effect as
    /// running documents finish.
    fn resize_doc_slots(&self, n: usize) {
        let mut count = self.doc_slot_count.lock().unwrap();
        if n > *count {
            self.doc_slots.add_permits(n - *count);
        } else if n < *count {
            let take = (*count - n) as u32;
            let slots = self.doc_slots.clone();
            match tokio::runtime::Handle::try_current() {
                Ok(h) => {
                    h.spawn(async move {
                        if let Ok(p) = slots.acquire_many_owned(take).await {
                            p.forget();
                        }
                    });
                }
                Err(_) => {
                    if let Ok(p) = slots.try_acquire_many_owned(take) {
                        p.forget();
                    }
                }
            }
        }
        *count = n;
    }

    /// Wait for a turn to process a document (see `doc_slots`).
    pub async fn doc_slot(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.doc_slots.clone().acquire_owned().await.expect("document slots are never closed")
    }

    pub fn notices(&self) -> Vec<Notice> {
        self.lock().notices.iter().cloned().collect()
    }

    // ------------------------------------------------------------ tasks

    pub fn list(&self) -> Vec<TaskView> {
        let g = self.lock();
        let idle = Runtime::default();
        let view = |t: &Task| {
            let r = g.rt.get(&t.id).unwrap_or(&idle);
            let (percent, elapsed, left) = if r.running { progress(r.started, &r.doc) } else { (0.0, 0, None) };
            let stage = match &r.doc {
                Some((i, n, p)) if *n > 1 => {
                    let (i, stage) = (i + 1, p.get().1);
                    tr!("Document {i} of {n}: {stage}", "Dokument {i} von {n}: {stage}")
                }
                Some((_, _, p)) => p.get().1,
                None => r.stage.clone(),
            };
            TaskView {
                task: t.masked(),
                running: r.running,
                queued: r.queued,
                manual: r.manual && (r.running || r.queued),
                next_run: r.next_run.filter(|_| t.enabled).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()),
                percent,
                elapsed,
                left,
                stage,
                pending: r.pending,
                again: r.again,
                trouble: r.trouble.clone(),
                last: g.states.get(&t.id).and_then(|s| {
                    s.last_run_result.map(|result| LastRun {
                        start: s.last_run_start.clone(),
                        result,
                        text: result.text(),
                        files: s.last_run_files,
                        pages: s.last_run_pages,
                    })
                }),
            }
        };
        g.tasks.iter().map(view).collect()
    }

    pub fn get(&self, id: &str) -> Option<Task> {
        self.lock().task(id).cloned()
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.lock().rt.get(id).is_some_and(|r| r.running || r.queued)
    }

    /// Check a task before it is saved or started; returns the problems in plain words.
    pub fn validate(&self, t: &Task) -> Vec<Problem> {
        let mut found = Vec::new();
        let name = t.name.trim().to_lowercase();
        if name.is_empty() {
            found.push(Problem::at("name", tr!("Please give the task a name.", "Bitte einen Namen für die Aufgabe eingeben.")));
        } else if self.lock().tasks.iter().any(|o| o.id != t.id && o.name.to_lowercase() == name) {
            found.push(Problem::at("name", tr!("There already is a task with this name.", "Eine Aufgabe mit diesem Namen gibt es schon.")));
        }
        found.extend(sources::folder_problems(t, cfg!(windows)));
        if t.start.when != When::Arrival && schedule::parse_time(&t.start.time).is_none() {
            found.push(Problem::at("start.time", tr!("Please enter a time such as 20:00.", "Bitte eine Uhrzeit wie 20:00 eingeben.")));
        }
        if t.start.when == When::Weekly && !t.start.days.contains(&true) {
            found.push(Problem::at("start.days", tr!("Please choose at least one day.", "Bitte mindestens einen Tag wählen.")));
        }
        if !(1..=31).contains(&t.start.month_day) {
            found.push(Problem::at("start.monthDay", tr!("Please enter a day from 1 to 31.", "Bitte einen Tag von 1 bis 31 eingeben.")));
        }
        if t.processing.hold_below > 100 {
            found.push(Problem::at("processing.holdBelow", tr!("Please enter a number from 0 to 100.", "Bitte eine Zahl von 0 bis 100 eingeben.")));
        }
        if let Some(code) = t.processing.languages.iter().find(|l| !engine::is_language(l)) {
            found.push(Problem::at("processing.languages", tr!("The language \"{code}\" is not known.", "Die Sprache „{code}“ ist nicht bekannt.")));
        }
        if t.processing.languages.is_empty() {
            found.push(Problem::at("processing.languages", tr!("Please choose at least one language.", "Bitte mindestens eine Sprache wählen.")));
        }
        if t.outputs.is_empty() {
            found.push(Problem::at("outputs", tr!("Please choose at least one output format.", "Bitte mindestens ein Ausgabeformat wählen.")));
        }
        for (i, o) in t.outputs.iter().enumerate() {
            if let Some(token) = naming::unknown_token(&o.name) {
                let text = tr!("The placeholder {token} does not exist.", "Den Platzhalter {token} gibt es nicht.");
                found.push(Problem::at(format!("outputs.{i}.name"), text));
            }
            if o.is_pdf() && o.pdf.archive && !o.pdf.password.is_empty() {
                let text = tr!(
                    "Archive files (PDF/A) must not have a password. Please choose one of the two.",
                    "Archivdateien (PDF/A) dürfen kein Kennwort haben. Bitte eins von beiden wählen."
                );
                found.push(Problem::at(format!("outputs.{i}.pdf.password"), text));
            }
        }
        found
    }

    /// What keeps a task from running now: wrong settings or folders that are not there.
    fn obstacles(&self, t: &Task) -> Vec<Problem> {
        let mut found = self.validate(t);
        if found.is_empty() {
            found = sources::missing_folders(t);
        }
        found
    }

    /// Save a task from the editor or the API. Masked passwords (`SECRET_MASK`) keep the
    /// stored ones of the same task.
    pub fn upsert(&self, mut t: Task) -> Result<Task, Vec<Problem>> {
        let stored = self.get(&t.id);
        if stored.is_none() {
            t.id.clear();
        } else if self.is_running(&t.id) {
            return Err(vec![running_text().into()]);
        }
        t.name = t.name.trim().to_string();
        let mut found = restore_secrets(&mut t, stored.as_ref());
        assign_uids(&mut t);
        found.extend(self.validate(&t));
        if found.is_empty() {
            // A task that is switched off may wait for a drive that is not connected.
            found.extend(sources::create_folders(&t).into_iter().filter(|_| t.enabled));
        }
        if !found.is_empty() {
            return Err(found);
        }
        self.store(t).map_err(|e| vec![e.into()])
    }

    /// Put a task into the list, without any checks.
    fn store(&self, mut t: Task) -> Result<Task, String> {
        {
            let mut g = self.lock();
            match g.tasks.iter_mut().find(|o| !t.id.is_empty() && o.id == t.id) {
                Some(slot) => *slot = t.clone(),
                None => {
                    t.id = new_id();
                    g.tasks.push(t.clone());
                }
            }
            g.dirty.tasks = true;
            let r = g.rt.entry(t.id.clone()).or_default();
            (r.next_run, r.look_at, r.trouble, r.pending, r.again) = (None, None, None, 0, 0);
            g.forget_start(&t.id);
        }
        self.save_checked()?;
        Ok(t)
    }

    /// `base`, or the first of `numbered(2)`, `numbered(3)` … that no task has yet.
    fn free_name(&self, base: String, numbered: impl Fn(usize) -> String) -> String {
        let g = self.lock();
        let free = |n: &String| !g.tasks.iter().any(|t| t.name.to_lowercase() == n.to_lowercase());
        if free(&base) {
            return base;
        }
        (2..).map(numbered).find(free).expect("endless")
    }

    /// Add a task from a file, of this or an older version. It stays switched off: its
    /// folders may not exist here. Returns a note if something needs attention.
    pub fn import(&self, v: serde_json::Value) -> Result<(Task, Option<String>), String> {
        let unknown = |e: String| tr!("This is not a task file ({e}).", "Das ist keine Aufgabendatei ({e}).");
        if v.get("input").is_none() && !crate::migrate::is_old(&v) {
            return Err(unknown("input?".into()));
        }
        let (mut t, note) = crate::migrate::task(v).map_err(unknown)?;
        let base = Some(t.name.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| tr!("Imported task", "Importierte Aufgabe"));
        t.name = self.free_name(base.clone(), |n| format!("{base} ({n})"));
        t.id.clear();
        t.enabled = false;
        t.clear_masks();
        t.outputs.iter_mut().for_each(|o| o.uid.clear());
        assign_uids(&mut t);
        Ok((self.store(t)?, note))
    }

    /// The copy starts switched off.
    pub fn copy(&self, id: &str) -> Result<Task, String> {
        let mut t = self.get(id).ok_or_else(not_found)?;
        let name = t.name.clone();
        t.name = self.free_name(tr!("{name} (copy)", "{name} (Kopie)"), |n| tr!("{name} (copy {n})", "{name} (Kopie {n})"));
        t.id.clear();
        t.enabled = false;
        self.store(t)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        if self.is_running(id) {
            return Err(running_text());
        }
        self.db(self.journal.forget(id))?;
        {
            let mut g = self.lock();
            g.tasks.retain(|t| t.id != id);
            g.states.remove(id);
            g.rt.remove(id);
            g.processed.remove(id);
            g.dirty.tasks = true;
            g.dirty.state = true;
        }
        let _ = std::fs::remove_file(files::list_path(&self.data_dir, id));
        self.save_checked()
    }

    /// Whether the task can start at all; an imported one may still lack folders.
    fn ready_to_start(&self, id: &str, create: bool) -> Result<(), Vec<Problem>> {
        let t = self.get(id).ok_or_else(|| vec![Problem::from(not_found())])?;
        let mut found = self.validate(&t);
        if found.is_empty() {
            found = if create { sources::create_folders(&t) } else { sources::missing_folders(&t) };
        }
        if found.is_empty() { Ok(()) } else { Err(found) }
    }

    /// Switch a task on or off. Switching off also ends its current run.
    pub fn set_enabled(&self, id: &str, on: bool) -> Result<(), Vec<Problem>> {
        if on {
            self.ready_to_start(id, true)?;
        }
        {
            let mut g = self.lock();
            let Inner { tasks, rt, dirty, .. } = &mut *g;
            if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
                t.enabled = on;
                dirty.tasks = true;
                let r = rt.entry(id.to_string()).or_default();
                (r.next_run, r.look_at, r.not_before, r.trouble) = (None, None, None, None);
                (r.pending, r.again) = (0, 0);
                g.forget_start(id);
            }
        }
        if !on {
            self.end_run(id);
        }
        self.save_checked().map_err(|e| vec![e.into()])
    }

    /// Run once now, whatever the schedule says.
    pub fn run_now(&self, id: &str) -> Result<(), Vec<Problem>> {
        if self.stopping.load(Ordering::Relaxed) {
            return Err(vec![stopping_text().into()]);
        }
        if self.is_paused() {
            return Err(vec![paused_text().into()]);
        }
        self.ready_to_start(id, false)?;
        self.enqueue(&mut self.lock(), id, true).map_err(|e| vec![e.into()])
    }

    fn enqueue(&self, g: &mut Inner, id: &str, manual: bool) -> Result<(), String> {
        let r = g.rt.entry(id.to_string()).or_default();
        if r.running || r.queued {
            return Ok(());
        }
        self.db(self.journal.enqueue(id, manual))?;
        (r.queued, r.manual, r.ended) = (true, manual, false);
        r.stage = tr!("Starting", "Startet");
        g.queue.push_back(id.to_string());
        Ok(())
    }

    /// The next running number of a task whose file names have one; `known` is the last one
    /// its run has seen.
    fn next_number(&self, t: &Task, known: i64) -> i64 {
        let mut g = self.lock();
        let state = g.states.entry(t.id.clone()).or_default();
        let last = state.counter.max(known);
        if !t.outputs.iter().any(|o| naming::uses_number(&o.name)) {
            return last;
        }
        state.counter = last + 1;
        g.dirty.state = true;
        last + 1
    }

    /// End the current (or queued) run at the next page.
    fn end_run(&self, id: &str) {
        let mut g = self.lock();
        let Inner { rt, queue, .. } = &mut *g;
        if let Some(r) = rt.get_mut(id) {
            r.cancel.store(true, Ordering::Relaxed);
            r.ended = true;
            if r.queued {
                let _ = self.db(self.journal.finish(id));
            }
            r.queued = false;
        }
        queue.retain(|q| q != id);
    }

    /// Stop the current run. A task that starts whenever a file is there would begin again
    /// at once, so it is switched off; returns whether that was the case.
    pub fn stop(&self, id: &str) -> Result<bool, Vec<Problem>> {
        let starts_again = self.get(id).is_some_and(|t| t.enabled && t.start.when == When::Arrival);
        if starts_again {
            self.set_enabled(id, false)?;
        } else {
            self.end_run(id);
        }
        Ok(starts_again)
    }

    // ------------------------------------------------------------ held files

    pub fn held(&self) -> Vec<HeldView> {
        let g = self.lock();
        let mut rows = Vec::new();
        for t in &g.tasks {
            let Some(state) = g.states.get(&t.id) else { continue };
            let mut seen = HashSet::new();
            let mut files: Vec<_> = state.held_files.iter().filter(|(_, h)| h.hold && !h.missing).collect();
            files.sort_by(|a, b| a.0.cmp(b.0));
            for (key, h) in files {
                let mut path = path_of(key);
                if t.input.combine == Combine::Folder {
                    path.pop();
                    if !seen.insert(path.clone()) {
                        continue;
                    }
                }
                rows.push(HeldView {
                    id: t.id.clone(),
                    task: t.name.clone(),
                    key: key.clone(),
                    name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    path: path.display().to_string(),
                    reason: h.reason.clone(),
                    uncertain: h.uncertain,
                });
            }
        }
        rows
    }

    /// Let a held file (or all files of its document) be processed again. `accept`: save it
    /// even if it is read with little certainty.
    pub fn release(&self, id: &str, key: &str, accept: bool) -> Result<(), String> {
        {
            let mut g = self.lock();
            if g.rt.get(id).is_some_and(|r| r.running) {
                return Err(tr!("Please wait until the task has finished its run.", "Bitte warten, bis der Lauf der Aufgabe zu Ende ist."));
            }
            let whole_folder = g.task(id).ok_or_else(not_found)?.input.combine == Combine::Folder;
            let held = &mut g.states.entry(id.to_string()).or_default().held_files;
            if !held.get(key).is_some_and(|h| h.hold) {
                return Err(tr!("This document is no longer held back.", "Dieses Dokument ist nicht mehr zurückgestellt."));
            }
            for (k, h) in held.iter_mut().filter(|(_, h)| h.hold) {
                if k == key || whole_folder && path_of(k).parent() == path_of(key).parent() {
                    *h = HeldFile { accepted: accept, ..Default::default() };
                }
            }
            g.dirty.state = true;
            if let Some(r) = g.rt.get_mut(id) {
                r.look_at = None;
            }
        }
        self.save_checked()
    }

    // ------------------------------------------------------------ logs

    /// Names of the log files of a task, newest first.
    pub fn logs(&self, id: &str) -> Vec<String> {
        if self.get(id).is_none() {
            return Vec::new();
        }
        let mut v: Vec<String> = std::fs::read_dir(self.data_dir.join("logs").join(id))
            .map(|r| r.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect())
            .unwrap_or_default();
        v.sort();
        v.reverse();
        v
    }

    pub fn log_text(&self, id: &str, name: &str) -> Option<String> {
        if !self.logs(id).iter().any(|l| l == name) {
            return None;
        }
        std::fs::read_to_string(self.data_dir.join("logs").join(id).join(name)).ok()
    }

    // ------------------------------------------------------------ going on after a crash

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Why nothing starts at the moment.
    pub fn paused(&self) -> Option<String> {
        self.is_paused().then(paused_text)
    }

    /// Continue after a crash.
    pub fn resume(self: &Arc<Self>) -> Result<(), String> {
        if self.paused.swap(false, Ordering::Relaxed) {
            if let Err(e) = self.resume_uploads() {
                // Stays available for another try.
                self.paused.store(true, Ordering::Relaxed);
                return Err(e);
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ starting by itself

    /// Called every second: look at folders where something has changed, start what is due.
    pub fn tick(self: &Arc<Self>) {
        if self.stopping.load(Ordering::Relaxed) || self.is_paused() || self.db_error.lock().unwrap().is_some() {
            return;
        }
        if self.storage().is_err() && self.save_checked().is_err() {
            return;
        }
        // Asked without holding `inner`, a file system may take its time.
        let watchers: Vec<(String, Arc<Mutex<Watcher>>)> = {
            let g = self.lock();
            let quiet = |t: &&Task| t.enabled && t.start.when == When::Arrival && g.rt.get(&t.id).is_some_and(|r| !r.looking && !r.running);
            g.tasks.iter().filter(quiet).map(|t| (t.id.clone(), g.rt[&t.id].watcher.clone())).collect()
        };
        let changed: HashSet<String> =
            watchers.into_iter().filter(|(_, w)| w.try_lock().is_ok_and(|mut w| w.changed())).map(|(id, _)| id).collect();

        let mut look = Vec::new();
        let mut start = Vec::new();
        {
            let mut g = self.lock();
            let now = Local::now();
            let clock = Instant::now();
            let mut due = Vec::new();
            let Inner { tasks, rt, states, processed, settings, dirty, .. } = &mut *g;
            for t in tasks.iter().filter(|t| t.enabled) {
                let r = rt.entry(t.id.clone()).or_default();
                if t.start.when != When::Arrival {
                    let state = states.entry(t.id.clone()).or_default();
                    let is_due = match r.next_run {
                        Some(next) => now >= next,
                        // The service was off at the planned time.
                        None => schedule::missed(&t.start, state.next_start, now),
                    };
                    if is_due && !r.running && !r.queued {
                        due.push((t.id.clone(), state.next_start));
                        r.next_run = None;
                    }
                    if r.next_run.is_none() {
                        r.next_run = schedule::next_start(&t.start, now);
                        let planned = r.next_run.map(|d| d.timestamp());
                        dirty.state |= state.next_start != planned;
                        state.next_start = planned;
                    }
                    continue;
                }
                if changed.contains(&t.id) {
                    r.look_at = r.look_at.map(|at| at.min(clock));
                }
                let wait = [r.look_at, r.not_before].into_iter().flatten().any(|at| clock < at);
                if wait || r.looking || r.running || r.queued {
                    continue;
                }
                r.looking = true;
                let held = states.get(&t.id).map(|s| s.held_files.clone()).unwrap_or_default();
                let known = processed.get(&t.id).cloned().unwrap_or_default();
                look.push((t.clone(), r.watcher.clone(), known, held, Duration::from_secs(settings.settle_secs)));
            }
            for (i, (id, _)) in due.iter().enumerate() {
                if self.enqueue(&mut g, id, false).is_err() {
                    // Not started: made up for after the restart this needs.
                    for (id, at) in &due[i..] {
                        g.states.entry(id.clone()).or_default().next_start = *at;
                    }
                    return;
                }
            }
            // Runs start side by side; how many documents are processed at the same time is
            // limited by the document slots.
            while let Some(id) = g.queue.pop_front() {
                if let Some(r) = g.rt.get_mut(&id) {
                    (r.queued, r.running, r.started, r.doc) = (false, true, Some(clock), None);
                    r.stage = tr!("Looking for files", "Sucht nach Dateien");
                    r.cancel = Arc::default();
                    start.push((id, r.cancel.clone()));
                }
            }
        }
        if self.storage().is_err() {
            self.save();
        }
        for (task, watcher, known, held, settle) in look {
            let me = self.clone();
            tokio::spawn(async move {
                let (clock, id) = (Instant::now(), task.id.clone());
                let other = me.clone();
                let look = move || {
                    let found = watcher.lock().unwrap().look(&task.input, &known, &held, settle)?;
                    // Said here once instead of failing over and over.
                    match other.obstacles(&task).into_iter().next().filter(|_| !found.ready.is_empty()) {
                        Some(p) => Err(p.text),
                        None => Ok(found),
                    }
                };
                let found = tokio::task::spawn_blocking(look).await;
                me.looked(&id, found.unwrap_or_else(|e| Err(e.to_string())), clock.elapsed());
            });
        }
        for (id, cancel) in start {
            let me = self.clone();
            tokio::spawn(async move { me.run_task(&id, cancel).await });
        }
    }

    /// The folder of a task that waits for files has been looked at, which took `time`.
    fn looked(&self, id: &str, found: Result<Scan, String>, time: Duration) {
        let mut changed = false;
        {
            let mut g = self.lock();
            let waits = g.task(id).is_some_and(|t| t.enabled && t.start.when == When::Arrival);
            let whole_folder = g.task(id).is_some_and(|t| t.input.combine == Combine::Folder);
            let Inner { rt, states, dirty, .. } = &mut *g;
            let Some(r) = rt.get_mut(id) else { return };
            r.looking = false;
            if !waits {
                return;
            }
            let now = Instant::now();
            // Large or slow folders are looked at less often.
            r.not_before = Some(now + Duration::from_secs(1).max(time * 10));
            match found {
                Err(e) => {
                    (r.trouble, r.pending, r.again) = (Some(e), 0, 0);
                    r.look_at = Some(now + LOOK_EVERY);
                }
                Ok(s) => {
                    (r.trouble, r.pending, r.again) = (trouble(&s, whole_folder), s.pending, s.again);
                    r.look_at = Some(now + s.recheck.map_or(LOOK_EVERY, |t| t.min(LOOK_EVERY)));
                    if let Some(state) = states.get_mut(id) {
                        changed = s.update_held(&mut state.held_files);
                        dirty.state |= changed;
                    }
                    if !s.ready.is_empty() && !self.stopping.load(Ordering::Relaxed) && !self.is_paused() {
                        let _ = self.enqueue(&mut g, id, false);
                    }
                }
            }
        }
        if changed {
            self.save();
        }
    }

    // ------------------------------------------------------------ shutting down

    /// Stop for good: nothing new starts, running documents are finished and their originals
    /// handled as usual. Shortly before `grace` is over, what still runs is cancelled at the
    /// next page. Returns whether everything finished in time; the files are saved either way.
    pub async fn shutdown(self: &Arc<Self>, grace: Duration) -> bool {
        self.stopping.store(true, Ordering::SeqCst);
        // While waiting after a crash the next start waits as well.
        if !self.is_paused() {
            let _ = self.db(self.journal.mark_stopped());
        }
        {
            let mut g = self.lock();
            g.queue.clear();
            g.rt.values_mut().for_each(|r| r.queued = false);
        }
        let t0 = Instant::now();
        let hard_at = grace.saturating_sub(Duration::from_secs(3)).max(grace / 2);
        let mut hard = false;
        loop {
            let busy = self.lock().rt.values().any(|r| r.running) || self.active_jobs.load(Ordering::SeqCst) > 0;
            let waited = t0.elapsed();
            if !busy || waited >= grace {
                self.save();
                return !busy;
            }
            if !hard && waited >= hard_at {
                hard = true;
                self.lock().rt.values().for_each(|r| r.cancel.store(true, Ordering::SeqCst));
                self.job_cancels.lock().unwrap().values().for_each(|c| c.store(true, Ordering::SeqCst));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Leftovers of runs that were killed: temporary output files (in the output folders and
    /// the job folders) and uploads that never finished. Returns how many were removed.
    pub fn sweep_leftovers(&self) -> usize {
        let mut dirs: HashSet<PathBuf> = HashSet::from([self.data_dir.join("jobs")]);
        for t in &self.lock().tasks {
            dirs.extend(t.outputs.iter().map(|o| &o.folder).chain([&t.input.error_folder, &t.input.done_folder]).map(|p| PathBuf::from(p.trim())));
        }
        let n: usize = dirs.iter().filter(|d| !d.as_os_str().is_empty() && d.is_dir()).map(|d| crate::outfile::sweep(d, 8)).sum();
        n + self.sweep_jobs(true)
    }

    /// Folders of single files that the page no longer shows. `all`: also those of uploads
    /// that broke off, which only a fresh start can tell.
    pub fn sweep_jobs(&self, all: bool) -> usize {
        let mut n = 0;
        // The results of a finished job are kept for a week.
        let before = |hours: u64| std::time::SystemTime::now() - Duration::from_secs(hours * 3600);
        let (hour_ago, week_ago) = (before(1), before(24 * 7));
        let mut known: HashSet<String> = self.jobs.lock().unwrap().iter().map(|j| j.id.clone()).collect();
        // Uploads still waiting (e.g. after a crash, until the processing is continued).
        known.extend(self.journal.uploads().unwrap_or_default().into_iter().map(|u| u.id));
        for e in std::fs::read_dir(self.data_dir.join("jobs")).into_iter().flatten().filter_map(|e| e.ok()) {
            let p = e.path();
            let limit = match single::finished(&p) {
                true => week_ago,
                false if all => hour_ago,
                false => continue,
            };
            let old = e.metadata().ok().and_then(|m| m.modified().ok()).is_some_and(|t| t < limit);
            let unknown = !known.contains(e.file_name().to_string_lossy().as_ref());
            if p.is_dir() && old && unknown && std::fs::remove_dir_all(&p).is_ok() {
                n += 1;
            }
        }
        n
    }
}

/// What is wrong with files in the folder, for the overview.
fn trouble(s: &Scan, whole_folder: bool) -> Option<String> {
    if let Some(first) = s.unreadable.first() {
        let (n, name) = (s.unreadable.len(), first.file_name().unwrap_or_default().to_string_lossy());
        return Some(tr!(
            "The service has no permission to read some files or folders: {n}, the first is {name}.",
            "Dem Dienst fehlt das Leserecht für Dateien oder Ordner: {n}, als Erstes für {name}."
        ));
    }
    let n = s.empty;
    if n > 0 && whole_folder {
        return Some(tr!(
            "Empty files in the folder: {n}. Their document waits until they are filled or removed.",
            "Leere Dateien im Ordner: {n}. Ihr Dokument wartet, bis sie gefüllt oder entfernt sind."
        ));
    }
    (n > 0).then(|| tr!("Empty files in the folder are skipped: {n}.", "Leere Dateien im Ordner werden übersprungen: {n}."))
}
