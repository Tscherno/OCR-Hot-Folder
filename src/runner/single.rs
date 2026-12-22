//! Single files sent from the web page: processed at once, with results to download.

use super::*;
use crate::engine::DocJob;
use crate::sources::InputFile;

/// One file sent from the web page.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub file: String,
    pub task_name: String,
    /// running | done | error
    pub status: &'static str,
    pub started: String,
    pub pages: usize,
    pub seconds: u64,
    /// Output file names (downloads by index).
    pub outputs: Vec<String>,
    #[serde(skip)]
    output_paths: Vec<PathBuf>,
    pub log: Vec<String>,
    /// The results are in the output folders of the task, not only here.
    pub kept: bool,
    /// Read with less certainty than the task asks for (percent).
    pub uncertain: Option<f32>,
    /// While running: share done (%), seconds still expected, current stage.
    pub percent: f32,
    pub left: Option<u64>,
    pub stage: String,
    #[serde(skip)]
    clock: Option<Instant>,
    #[serde(skip)]
    progress: Arc<engine::Progress>,
}

/// An uploaded file on its way in (see `Manager::prepare_single`).
#[derive(Debug)]
pub struct SingleUpload {
    id: String,
    name: String,
    task: Task,
    dir: PathBuf,
    /// Where the upload is to be written.
    pub path: PathBuf,
    /// Handed on to `start_single`, which takes care of the folder from then on.
    started: bool,
}

/// An upload that never reached `start_single` (error, or the client went away while
/// sending: then the request is dropped mid-way) leaves nothing behind.
impl Drop for SingleUpload {
    fn drop(&mut self) {
        if !self.started {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// Counts a single file as running until it is dropped (also when it panics).
struct Active(Arc<Manager>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.active_jobs.fetch_sub(1, Ordering::SeqCst);
    }
}

const LOG_NAME: &str = "log.txt";

/// Whether a job folder holds a finished job ("protokoll.txt": before version 0.2).
pub fn finished(dir: &Path) -> bool {
    [LOG_NAME, "protokoll.txt"].iter().any(|n| dir.join(n).exists())
}

impl Manager {
    /// The single files of this run of the service, newest first.
    pub fn jobs(&self) -> Vec<Job> {
        let mut jobs: Vec<Job> = self.jobs.lock().unwrap().iter().rev().cloned().collect();
        for j in jobs.iter_mut().filter(|j| j.status == "running") {
            (j.percent, j.seconds, j.left) = progress(j.clock, &Some((0, 1, j.progress.clone())));
            j.stage = j.progress.get().1;
        }
        jobs
    }

    /// Name and place of a result.
    pub fn job_output(&self, id: &str, idx: usize) -> Option<(String, PathBuf)> {
        let g = self.jobs.lock().unwrap();
        let j = g.iter().find(|j| j.id == id)?;
        Some((j.outputs.get(idx)?.clone(), j.output_paths.get(idx)?.clone()))
    }

    fn update_job(&self, id: &str, f: impl FnOnce(&mut Job)) {
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
            f(j);
        }
    }

    /// First half of processing one uploaded file: checks the name and task and makes the
    /// job folder. The upload is then written to `SingleUpload::path` and handed to
    /// `start_single`. Without a task the standard settings apply.
    pub fn prepare_single(&self, task_id: Option<&str>, file_name: &str) -> Result<SingleUpload, String> {
        let clean = |c: char| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c };
        let name: String = Path::new(file_name.trim()).file_name().and_then(|n| n.to_str()).unwrap_or("").chars().map(clean).collect();
        if name.is_empty() {
            return Err(tr!("Please choose a file.", "Bitte eine Datei auswählen."));
        }
        if self.stopping.load(Ordering::Relaxed) {
            return Err(stopping_text());
        }
        let ext = sources::ext_of(Path::new(&name));
        if !sources::INPUT_EXTS.contains(&ext.as_str()) {
            return Err(tr!(
                "Files of the type .{ext} cannot be read, only PDF, TIFF, JPEG, PNG, BMP and GIF.",
                "Dateien vom Typ .{ext} können nicht gelesen werden, nur PDF, TIFF, JPEG, PNG, BMP und GIF."
            ));
        }
        let task = match task_id.filter(|t| !t.is_empty()) {
            Some(t) => self.get(t).ok_or_else(not_found)?,
            None => Task { name: tr!("Standard settings", "Standardeinstellungen"), ..Task::default() },
        };
        let id = new_id().replacen('t', "j", 1);
        let dir = self.data_dir.join("jobs").join(&id);
        let path = dir.join("in").join(&name);
        std::fs::create_dir_all(dir.join("in")).map_err(|e| e.to_string())?;
        Ok(SingleUpload { id, name, task, dir, path, started: false })
    }

    /// Continue the uploads of the previous run of the service, only those that had not
    /// been started: the results of the others may exist already. An entry that cannot be
    /// continued does not stop the others.
    pub fn resume_uploads(self: &Arc<Self>) -> Result<(), String> {
        loop {
            // Uploads of this run are not in the list, they take care of themselves.
            let Some(u) = self.left_uploads.lock().unwrap().front().cloned() else { return Ok(()) };
            self.resume_upload(u)?;
            self.left_uploads.lock().unwrap().pop_front();
        }
    }

    fn resume_upload(self: &Arc<Self>, u: crate::journal::Upload) -> Result<(), String> {
        let valid_id = u.id.strip_prefix('j').is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()));
        if !valid_id || Path::new(&u.name).file_name().and_then(|n| n.to_str()) != Some(&u.name) {
            // Never touch files for such an entry, its name could point anywhere.
            return self.db(self.journal.end_upload(&u.id));
        }
        let dir = self.data_dir.join("jobs").join(&u.id);
        let path = dir.join("in").join(&u.name);
        let config = serde_json::from_str(&u.config).map_err(|e| e.to_string()).and_then(crate::migrate::task).ok().map(|(t, _)| t);
        let unreadable = config.is_none();
        let mut task = config.unwrap_or_default();
        let old = self.get(&task.id);
        let lost_password = !restore_secrets(&mut task, old.as_ref()).is_empty();
        let empty = !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0);
        let nowhere = u.keep && (old.is_none() || !sources::folder_problems(&task, cfg!(windows)).is_empty());
        if !(u.started || unreadable || lost_password || empty || nowhere) {
            if self.stopping.load(Ordering::Relaxed) {
                return Err(stopping_text());
            }
            return self.start_single(SingleUpload { id: u.id, name: u.name, task, dir, path, started: true }, u.keep).map(|_| ());
        }
        if !finished(&dir) {
            let reason = i18n::error(tr!(
                "Interrupted, or its settings no longer exist. Please send the file again if its result is missing.",
                "Unterbrochen, oder die Einstellungen dazu gibt es nicht mehr. Bitte die Datei neu senden, falls das Ergebnis fehlt."
            ));
            if dir.is_dir() {
                std::fs::write(dir.join(LOG_NAME), &reason).map_err(|e| e.to_string())?;
            }
            let r = engine::DocResult { errors: 1, log: vec![reason], ..Default::default() };
            self.db(self.journal.record(&task, &u.name, &r, 0, None))?;
        }
        self.db(self.journal.end_upload(&u.id))
    }

    /// Process an uploaded file (see `prepare_single`). With `keep` the results go to the
    /// output folders of the task, otherwise they are only offered for download.
    pub fn start_single(self: &Arc<Self>, mut up: SingleUpload, keep: bool) -> Result<Job, String> {
        let empty = std::fs::metadata(&up.path).map_or(true, |m| m.len() == 0);
        let gone = || sources::missing_folders(&up.task).into_iter().find(|p| p.field.starts_with("outputs"));
        let problem = if empty {
            Some(tr!("This file is empty.", "Diese Datei ist leer."))
        } else if self.stopping.load(Ordering::Relaxed) {
            Some(stopping_text())
        } else if keep {
            sources::folder_problems(&up.task, cfg!(windows)).into_iter().find(|p| p.field.starts_with("outputs")).or_else(gone).map(|p| p.text)
        } else {
            None
        };
        if let Some(p) = problem {
            up.started = false;
            return Err(p);
        }
        up.started = true;
        let (id, name, dir) = (up.id.clone(), up.name.clone(), up.dir.clone());
        let mut task = up.task.clone();
        self.db(self.journal.queue_upload(&id, &name, &task, keep))?;
        if !keep {
            // Outputs of the same format, which differ only in name or folder, would give the
            // same document twice.
            let mut seen = HashSet::new();
            task.outputs.retain(|o| seen.insert(o.format.ext()));
            let out = dir.join("out");
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            task.outputs.iter_mut().for_each(|o| o.folder = out.display().to_string());
        }
        // Nobody waits for a decision here, the page shows when the text is uncertain.
        let limit = std::mem::take(&mut task.processing.hold_below) as f32;
        let number = if keep { self.next_number(&task, 0) } else { 1 };
        if keep {
            self.save();
        }
        let waiting = engine::Progress::default();
        waiting.set(0.0, tr!("Waiting for its turn", "Wartet, bis es an der Reihe ist"));
        let job = Job {
            id: id.clone(),
            file: name.clone(),
            task_name: task.name.clone(),
            status: "running",
            started: ts(),
            pages: 0,
            seconds: 0,
            outputs: vec![],
            output_paths: vec![],
            log: vec![],
            kept: keep,
            uncertain: None,
            percent: 0.0,
            left: None,
            stage: waiting.get().1,
            clock: Some(Instant::now()),
            progress: Arc::new(waiting),
        };
        {
            let mut g = self.jobs.lock().unwrap();
            g.push_back(job.clone());
            // Only finished jobs are dropped (with their files); running and waiting ones stay.
            while g.len() > 30 {
                let Some(old) = g.iter().position(|j| j.status != "running").and_then(|i| g.remove(i)) else { break };
                let _ = std::fs::remove_dir_all(self.data_dir.join("jobs").join(old.id));
            }
        }
        let doc = DocJob {
            files: vec![InputFile { path: up.path.clone(), rel_dir: PathBuf::new(), stem: String::new(), ext: sources::ext_of(&up.path), key: String::new() }],
            name: up.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            ext: sources::ext_of(&up.path),
            task,
            number,
            rel_dir: PathBuf::new(),
            progress: job.progress.clone(),
        };
        self.active_jobs.fetch_add(1, Ordering::SeqCst);
        let me = self.clone();
        tokio::spawn(async move { me.single(id, name, dir, doc, limit).await });
        Ok(job)
    }

    async fn single(self: Arc<Self>, id: String, name: String, dir: PathBuf, doc: DocJob, limit: f32) {
        let _active = Active(self.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        self.job_cancels.lock().unwrap().insert(id.clone(), cancel.clone());
        let turn = self.doc_slot().await;
        let task = doc.task.clone();
        let clock = Instant::now();
        // Not started: it stays in the queue for the next start of the service.
        let refused = if self.stopping.load(Ordering::Relaxed) { Err(stopping_text()) } else { self.db(self.journal.start_upload(&id)) };
        let r = match refused {
            Ok(()) => engine::process_document(doc, &cancel).await,
            Err(e) => {
                self.job_cancels.lock().unwrap().remove(&id);
                self.update_job(&id, |j| {
                    j.status = "error";
                    j.log.push(e);
                });
                return;
            }
        };
        drop(turn);
        let ms = clock.elapsed().as_millis() as u64;
        let _ = self.db(self.journal.record(&task, &name, &r, ms, None));
        self.job_cancels.lock().unwrap().remove(&id);
        // Kept beside the files of the job, so the log is still there after a restart.
        let _ = std::fs::write(dir.join(LOG_NAME), r.log.join("\n"));
        // The person still has the file; nothing here needs it any more.
        let _ = std::fs::remove_dir_all(dir.join("in"));
        self.update_job(&id, |j| {
            j.pages = r.pages;
            j.uncertain = r.lowest.filter(|c| *c < limit);
            j.seconds = clock.elapsed().as_secs();
            j.outputs = r.outputs.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
            j.output_paths = r.outputs;
            j.log = r.log;
            j.status = if r.errors == 0 && !j.outputs.is_empty() { "done" } else { "error" };
        });
        let _ = self.db(self.journal.end_upload(&id));
    }
}
