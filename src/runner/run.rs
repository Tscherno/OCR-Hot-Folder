//! One run of a task: work through the files of its folder, document by document.

use super::*;
use crate::engine::DocJob;
use crate::sources::InputFile;

/// How long a run started by hand or by schedule waits for files that are not complete, on
/// top of the time every file must stay unchanged.
const WAIT_FOR_FILES: Duration = Duration::from_secs(600);
/// A document that failed is tried again after this time.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The files of one document.
struct Document {
    name: String,
    ext: String,
    rel_dir: PathBuf,
    files: Vec<InputFile>,
}

#[derive(Default)]
struct Totals {
    pages: usize,
    files: usize,
    warnings: usize,
    errors: usize,
    held: usize,
}

/// A run in progress.
struct Run<'a> {
    m: &'a Manager,
    task: &'a Task,
    settings: &'a Settings,
    cancel: &'a Arc<AtomicBool>,
    watcher: Arc<Mutex<Watcher>>,
    state: TaskState,
    processed: Arc<ProcessedList>,
    log: Vec<String>,
    sum: Totals,
    /// The database cannot be written: the queue entry stays for the next start.
    interrupted: bool,
}

/// Whether the run goes on.
#[derive(PartialEq)]
enum Next {
    Go,
    Stop,
}

impl Run<'_> {
    fn line(&mut self, text: impl std::fmt::Display) {
        self.log.push(format!("{}  {text}", ts()));
    }

    fn stopping(&self) -> bool {
        self.m.stopping.load(Ordering::Relaxed)
    }

    fn canceled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn show(&self, stage: String, doc: Doc) {
        if let Some(r) = self.m.lock().rt.get_mut(&self.task.id) {
            (r.stage, r.doc) = (stage, doc);
        }
    }

    async fn look(&self) -> Result<Scan, String> {
        let (watcher, input) = (self.watcher.clone(), self.task.input.clone());
        let (known, held) = (self.processed.clone(), self.state.held_files.clone());
        let settle = Duration::from_secs(self.settings.settle_secs);
        tokio::task::spawn_blocking(move || watcher.lock().unwrap().look(&input, &known, &held, settle)).await.unwrap_or_else(|e| Err(e.to_string()))
    }

    /// Process what is ready. A run of a folder that is watched ends there, the next files
    /// start the next one; any other run also waits for files still being copied.
    async fn work(&mut self, waits: bool) {
        let patience = WAIT_FOR_FILES + Duration::from_secs(self.settings.settle_secs);
        let mut wait_until = Instant::now() + patience;
        loop {
            let found = match self.look().await {
                Ok(s) => s,
                Err(e) => {
                    self.sum.errors += 1;
                    self.line(i18n::error(e));
                    return;
                }
            };
            found.update_held(&mut self.state.held_files);
            let docs = documents(&self.task.input, found.ready);
            if !docs.is_empty() {
                let (n, files) = (docs.len(), docs.iter().map(|d| d.files.len()).sum::<usize>());
                if n == files {
                    self.line(tr!("New files: {files}", "Neue Dateien: {files}"));
                } else {
                    self.line(tr!("New documents: {n} (files: {files})", "Neue Dokumente: {n} (Dateien: {files})"));
                }
                for (i, doc) in docs.into_iter().enumerate() {
                    if self.document(doc, i, n).await == Next::Stop {
                        return;
                    }
                }
                wait_until = Instant::now() + patience;
                if waits {
                    continue;
                }
            }
            let n = found.pending;
            if !waits || n == 0 {
                return;
            }
            if Instant::now() >= wait_until {
                self.line(tr!("Files that are still not complete are left for the next run: {n}", "Noch immer nicht vollständige Dateien bleiben für den nächsten Lauf liegen: {n}"));
                return;
            }
            self.show(tr!("Waiting until files are complete: {n}", "Wartet, bis Dateien vollständig sind: {n}"), None);
            let wake = Instant::now() + found.recheck.unwrap_or(Duration::from_secs(2)).clamp(Duration::from_millis(500), Duration::from_secs(5));
            while Instant::now() < wake {
                if self.canceled() || self.stopping() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }

    async fn document(&mut self, doc: Document, i: usize, n: usize) -> Next {
        let progress = Arc::new(engine::Progress::default());
        progress.set(0.0, tr!("Waiting for its turn", "Wartet, bis es an der Reihe ist"));
        self.show(String::new(), Some((i, n, progress.clone())));
        let _turn = self.m.doc_slot().await;
        // The service may have begun to stop while this document waited.
        if self.canceled() || self.stopping() {
            return Next::Stop;
        }
        let Document { name, ext, rel_dir, files } = doc;
        let label = if ext.is_empty() { name.clone() } else { format!("{name}.{ext}") };
        self.line(format!("– {label}"));
        if !self.still_the_same(&files).await {
            self.line(tr!("It has just been changed or removed and is looked at again later.", "Gerade geändert oder entfernt, wird später noch einmal angesehen."));
            return Next::Go;
        }
        let keys: Vec<String> = files.iter().map(|f| f.key.clone()).collect();
        // Files on hold are only here because another file of their document has changed.
        for k in &keys {
            if self.state.held_files.get(k).is_some_and(|h| h.hold) {
                self.state.held_files.remove(k);
            }
        }
        self.state.counter = self.m.next_number(self.task, self.state.counter);
        if self.m.db(self.m.journal.begin(&self.task.id, &keys, &self.state)).map_err(|e| self.line(i18n::error(e))).is_err() {
            self.sum.errors += 1;
            self.interrupted = true;
            return Next::Stop;
        }

        let mut task = self.task.clone();
        if keys.iter().any(|k| self.state.held_files.get(k).is_some_and(|h| h.accepted)) {
            task.processing.hold_below = 0;
        }
        let clock = Instant::now();
        let job = DocJob { task, files: files.clone(), name, ext, number: self.state.counter, rel_dir, progress };
        let mut r = engine::process_document(job, self.cancel).await;
        for l in std::mem::take(&mut r.log) {
            self.line(&l);
            r.log.push(l);
        }
        self.sum.pages += r.pages;
        self.sum.files += files.len();
        self.sum.warnings += r.warnings;
        self.sum.errors += r.errors;

        let mut remember: &[String] = &[];
        if r.errors == 0 && !r.outputs.is_empty() {
            keys.iter().for_each(|k| drop(self.state.held_files.remove(k)));
            if self.task.input.originals == Originals::Keep {
                Arc::make_mut(&mut self.processed).absorb(keys.clone());
                remember = &keys;
            } else {
                self.finish_originals(files, &mut r).await;
            }
        } else if let Some(reason) = &r.review {
            self.sum.held += 1;
            for k in &keys {
                *self.state.held_files.entry(k.clone()).or_default() = HeldFile { hold: true, uncertain: true, reason: reason.clone(), ..Default::default() };
            }
        } else if !self.canceled() {
            self.failed(files, &r).await;
        }
        let ms = clock.elapsed().as_millis() as u64;
        if self.m.db(self.m.journal.record(self.task, &label, &r, ms, Some((&self.state, remember)))).map_err(|e| self.line(i18n::error(e))).is_err() {
            self.sum.errors += 1;
            self.interrupted = true;
            return Next::Stop;
        }
        Next::Go
    }

    /// Whether the document still consists of exactly these files. It may have waited for
    /// hours, and a folder may have received more pages meanwhile.
    async fn still_the_same(&self, files: &[InputFile]) -> bool {
        if self.task.input.combine == Combine::Folder {
            let Ok(now) = self.look().await else { return false };
            return now.ready.iter().filter(|f| f.rel_dir == files[0].rel_dir).map(|f| &f.key).eq(files.iter().map(|f| &f.key));
        }
        let check = files.to_vec();
        tokio::task::spawn_blocking(move || check.iter().all(InputFile::unchanged)).await.unwrap_or(false)
    }

    /// Move or delete the originals of a finished document.
    async fn finish_originals(&mut self, files: Vec<InputFile>, r: &mut engine::DocResult) {
        let input = self.task.input.clone();
        let (lines, stuck) = tokio::task::spawn_blocking(move || sources::finish(&input, &files)).await.unwrap_or_default();
        // Done, but the original is still there: do not process it again.
        for key in stuck {
            let reason = tr!(
                "It was processed, but the original could not be moved or deleted.",
                "Verarbeitet, aber das Original konnte nicht verschoben oder gelöscht werden."
            );
            self.state.held_files.insert(key, HeldFile { hold: true, done: true, reason, ..Default::default() });
        }
        self.sum.warnings += lines.len();
        r.warnings += lines.len();
        for l in lines {
            self.line(&l);
            r.log.push(l);
        }
    }

    /// A document failed: try again later, or set it aside after the last attempt.
    async fn failed(&mut self, files: Vec<InputFile>, r: &engine::DocResult) {
        let max = self.settings.attempts;
        let mut attempts = 0;
        for f in &files {
            let h = self.state.held_files.entry(f.key.clone()).or_default();
            h.attempts += 1;
            attempts = attempts.max(h.attempts);
        }
        // With some of the outputs written another attempt would write them twice.
        let partial = !r.outputs.is_empty();
        if !partial && attempts < max {
            let secs = RETRY_AFTER.as_secs();
            self.line(tr!(
                "The document stays where it is, attempt {attempts} of {max}. It is tried again after {secs} seconds at the earliest.",
                "Das Dokument bleibt liegen, Versuch {attempts} von {max}. Neuer Versuch frühestens nach {secs} Sekunden."
            ));
            let mut w = self.watcher.lock().unwrap();
            files.iter().for_each(|f| w.seen.wait(&f.path, RETRY_AFTER));
            return;
        }
        let why = r.log.iter().find(|l| i18n::is_problem(l)).cloned().unwrap_or_default();
        let reason = if partial {
            tr!(
                "Only some of the output files could be saved. {why}",
                "Es konnte nur ein Teil der Ausgabedateien gespeichert werden. {why}"
            )
        } else {
            tr!("Failed {attempts} times. {why}", "{attempts}-mal fehlgeschlagen. {why}")
        };
        let (input, all) = (self.task.input.clone(), files.clone());
        let (lines, moved) = tokio::task::spawn_blocking(move || sources::set_aside(&input, &all)).await.unwrap_or_default();
        lines.iter().for_each(|l| self.line(l));
        for f in &files {
            if moved.contains(&f.key) {
                self.state.held_files.remove(&f.key);
            } else if let Some(h) = self.state.held_files.get_mut(&f.key) {
                (h.hold, h.reason) = (true, reason.clone());
            }
        }
        if moved.len() < files.len() {
            self.line(tr!("It is held back until you decide about it or the file changes.", "Es ist zurückgestellt, bis du darüber entscheidest oder die Datei sich ändert."));
        }
    }
}

impl Manager {
    pub(super) async fn run_task(self: &Arc<Self>, id: &str, cancel: Arc<AtomicBool>) {
        let (task, settings, state, processed, watcher, manual) = {
            let mut g = self.lock();
            let Some(t) = g.task(id).cloned() else {
                g.rt.remove(id);
                return;
            };
            let r = g.rt.entry(id.to_string()).or_default();
            let (watcher, manual) = (r.watcher.clone(), r.manual);
            (t, g.settings.clone(), g.states.get(id).cloned().unwrap_or_default(), g.processed.get(id).cloned().unwrap_or_default(), watcher, manual)
        };
        let started = Instant::now();
        let start_time = ts();
        let mut run = Run {
            m: self,
            task: &task,
            settings: &settings,
            cancel: &cancel,
            watcher,
            state,
            processed,
            log: Vec::new(),
            sum: Totals::default(),
            interrupted: false,
        };
        let (name, folder) = (&task.name, &task.input.folder);
        run.line(tr!("Task: {name}", "Aufgabe: {name}"));
        run.line(tr!("Input folder: {folder}", "Eingangsordner: {folder}"));
        for o in &task.outputs {
            let (format, folder) = (o.format.label(), &o.folder);
            run.line(tr!("Output: {format} to {folder}", "Ausgabe: {format} nach {folder}"));
        }
        let (me, t) = (self.clone(), task.clone());
        let problems = tokio::task::spawn_blocking(move || me.obstacles(&t)).await.unwrap_or_default();
        if problems.is_empty() {
            run.work(manual || task.start.when != When::Arrival).await;
        } else {
            run.sum.errors += 1;
            problems.into_iter().for_each(|p| run.line(i18n::error(p.text)));
        }

        // A shutdown sets the cancel flag as well when its time runs out.
        let by_person = self.lock().rt.get(id).is_some_and(|r| r.ended);
        let by_shutdown = self.stopping.load(Ordering::Relaxed) && !by_person;
        let result = match &run.sum {
            _ if by_shutdown || cancel.load(Ordering::Relaxed) => RunResult::Canceled,
            s if s.errors > 0 && s.pages > 0 => RunResult::OkWithErrors,
            s if s.errors > 0 => RunResult::Failed,
            s if s.files == 0 => RunResult::NothingDone,
            s if s.held > 0 => RunResult::Review,
            s if s.warnings > 0 => RunResult::OkWithWarnings,
            _ => RunResult::Ok,
        };
        if by_shutdown {
            run.line(tr!("The service is shutting down. The remaining files are processed after the next start.", "Der Dienst wird beendet. Die übrigen Dateien werden nach dem nächsten Start verarbeitet."));
        }
        let (secs, text) = (started.elapsed().as_secs(), result.text());
        let (pages, files, errors, warnings) = (run.sum.pages, run.sum.files, run.sum.errors, run.sum.warnings);
        run.line(tr!(
            "{text}. Pages: {pages}, errors: {errors}, warnings: {warnings}, time: {}:{:02} min",
            "{text}. Seiten: {pages}, Fehler: {errors}, Warnungen: {warnings}, Dauer: {}:{:02} min";
            secs / 60, secs % 60
        ));
        let Run { mut state, processed, log, interrupted, .. } = run;

        // Looking into an empty folder leaves no trace, unless a person asked for it.
        let quiet = result == RunResult::NothingDone && !manual;
        if !quiet {
            self.write_log(id, &log, settings.keep_logs);
            state.last_run_start = Some(start_time);
            state.last_run_files = files;
            state.last_run_pages = pages;
            state.last_run_result = Some(result);
        }
        let mut keep_entry = by_shutdown || interrupted;
        {
            let mut g = self.lock();
            // Kept in the database until the state is safely in its own file.
            if !keep_entry {
                keep_entry = self.db(self.journal.begin(id, &[], &state)).is_err();
            }
            // Single files saved for this task have taken numbers of their own.
            state.counter = state.counter.max(g.states.get(id).map_or(0, |s| s.counter));
            g.states.insert(id.to_string(), state);
            g.processed.insert(id.to_string(), processed);
            g.dirty.state |= !quiet;
            if let Some(r) = g.rt.get_mut(id) {
                (r.running, r.manual, r.started, r.doc, r.stage) = (false, false, None, None, String::new());
                r.look_at = None;
            }
            if !quiet {
                let level = match result {
                    RunResult::Ok => "ok",
                    RunResult::NothingDone => "info",
                    RunResult::OkWithWarnings | RunResult::Review | RunResult::Canceled => "warn",
                    _ => "error",
                };
                g.notice(&task.name, text.clone(), level);
            }
        }
        if self.save_checked().is_ok() && !keep_entry {
            // Under the lock: the next run may be queued at any moment, and needs the entry.
            let g = self.lock();
            if !g.rt.get(id).is_some_and(|r| r.running || r.queued) {
                let _ = self.db(self.journal.finish(id));
            }
        }
        if !settings.webhook.is_empty() && result != RunResult::NothingDone {
            let body = serde_json::json!({ "task": task.name, "result": result, "text": text, "pages": pages, "files": files, "errors": errors, "warnings": warnings });
            call_webhook(&settings.webhook, &body.to_string()).await;
        }
    }

    fn write_log(&self, id: &str, lines: &[String], keep: usize) {
        let dir = self.data_dir.join("logs").join(id);
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(format!("{}.log", Local::now().format("%Y%m%d-%H%M%S"))), lines.join("\r\n") + "\r\n");
        for old in self.logs(id).into_iter().skip(keep) {
            let _ = std::fs::remove_file(dir.join(old));
        }
    }
}

/// Which files belong together.
fn documents(i: &Input, files: Vec<InputFile>) -> Vec<Document> {
    if i.combine == Combine::File {
        return files.into_iter().map(|f| Document { name: f.stem.clone(), ext: f.ext.clone(), rel_dir: f.rel_dir.clone(), files: vec![f] }).collect();
    }
    let mut folders: Vec<(PathBuf, Vec<InputFile>)> = Vec::new();
    for f in files {
        match folders.iter_mut().find(|(d, _)| *d == f.rel_dir) {
            Some((_, list)) => list.push(f),
            None => folders.push((f.rel_dir.clone(), vec![f])),
        }
    }
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    folders
        .into_iter()
        .map(|(dir, files)| Document {
            name: name(&dir).or_else(|| name(Path::new(i.folder.trim()))).unwrap_or_else(|| tr!("Document", "Dokument")),
            ext: String::new(),
            rel_dir: dir.parent().map(Path::to_path_buf).unwrap_or_default(),
            files,
        })
        .collect()
}

/// POST a small JSON message to an http:// address (no TLS).
async fn call_webhook(url: &str, body: &str) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Some(rest) = url.strip_prefix("http://") else { return };
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let address = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let send = async {
        let mut s = tokio::net::TcpStream::connect(&address).await?;
        let head = format!("POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        s.write_all(head.as_bytes()).await?;
        s.write_all(body.as_bytes()).await?;
        // Some servers drop a request whose sender does not wait for the answer.
        let _ = s.read(&mut [0u8; 256]).await?;
        Ok::<_, std::io::Error>(())
    };
    match tokio::time::timeout(Duration::from_secs(10), send).await {
        Ok(Ok(())) => {}
        failed => {
            let e = failed.err().map(|e| e.to_string()).unwrap_or_else(|| "I/O".into());
            eprintln!("{}", i18n::warning(tr!("the notification to {host} failed ({e})", "die Benachrichtigung an {host} ist fehlgeschlagen ({e})")));
        }
    }
}
