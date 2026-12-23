use super::files::list_path;
use super::*;
use serde_json::json;

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ocr-hotfolder-test-runner-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn copies(d: &Path, prefix: &str) -> Vec<PathBuf> {
    let name = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().starts_with(prefix);
    std::fs::read_dir(d).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(name).collect()
}

fn read(p: PathBuf) -> String {
    std::fs::read_to_string(p).unwrap()
}

/// A valid task with folders below `d`.
fn task(d: &Path, name: &str) -> Task {
    let mut t = Task { name: name.into(), ..new_task(d) };
    std::fs::create_dir_all(&t.input.folder).unwrap();
    // Nothing to read on the test pages, and quick.
    t.processing.accuracy = Accuracy::Fast;
    t.processing.page = PageImage::Original;
    t.outputs[0].pdf.archive = false;
    t
}

/// A page with a black bar, saved as `name`.
fn page(d: &Path, name: &str) -> PathBuf {
    let mut img = image::RgbImage::from_pixel(620, 877, image::Rgb([255; 3]));
    for (x, y) in (100..500).flat_map(|x| (100..130).map(move |y| (x, y))) {
        img.put_pixel(x, y, image::Rgb([0; 3]));
    }
    let p = d.join(name);
    img.save(&p).unwrap();
    p
}

fn fields(problems: &[Problem]) -> Vec<&str> {
    problems.iter().map(|p| p.field.as_str()).collect()
}

fn listed(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// Let the service work until `done`, at most a minute.
async fn until(m: &Arc<Manager>, done: impl Fn() -> bool) {
    let t0 = Instant::now();
    while !done() {
        assert!(t0.elapsed().as_secs() < 60, "took too long: {}", serde_json::to_string(&m.list()).unwrap());
        m.tick();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// -------------------------------------------------------------------- stored files

#[test]
fn damaged_task_list_is_kept_and_valid_tasks_survive() {
    let d = temp_dir("broken");
    let mut list = json!([Task { id: "t1".into(), name: "Good".into(), ..Task::default() }]);
    // A task with a value this version does not know.
    list.as_array_mut().unwrap().push(json!({ "id": "t2", "name": "Unknown", "start": { "when": "everyFortnight" } }));
    std::fs::write(d.join("tasks.json"), list.to_string()).unwrap();
    let m = Manager::load(d.clone()).unwrap();
    assert_eq!(m.list().iter().map(|v| v.task.name.clone()).collect::<Vec<_>>(), ["Good"]);
    assert_eq!(m.warnings().len(), 1);
    let kept = copies(&d, "tasks.json.bad-");
    assert_eq!(kept.len(), 1);
    assert_eq!(read(kept[0].clone()), list.to_string(), "the copy is the untouched original");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn unreadable_files_are_copied_aside_not_overwritten() {
    let d = temp_dir("garbage");
    std::fs::write(d.join("tasks.json"), "[{ broken").unwrap();
    std::fs::write(d.join("state.json"), "not json").unwrap();
    let m = Manager::load(d.clone()).unwrap();
    assert!(m.list().is_empty(), "no first task replaces a damaged list");
    assert_eq!(m.warnings().len(), 2);
    assert_eq!((copies(&d, "tasks.json.bad-").len(), copies(&d, "state.json.bad-").len()), (1, 1));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn readable_states_survive_a_damaged_one() {
    let d = temp_dir("states");
    std::fs::write(d.join("state.json"), r#"{ "a": { "counter": 5 }, "b": { "counter": "many" } }"#).unwrap();
    let m = Manager::load(d.clone()).unwrap();
    assert_eq!(m.lock().states["a"].counter, 5);
    assert_eq!(m.warnings().len(), 1);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn first_start_creates_a_task_that_can_be_switched_on() {
    let d = temp_dir("first");
    let m = Manager::load(d.clone()).unwrap();
    let t = &m.list()[0].task;
    assert!(!t.enabled && m.warnings().is_empty() && d.join("tasks.json").exists());
    assert_eq!(m.validate(t), []);
    m.set_enabled(&t.id, true).unwrap();
    let folders = [&t.input.folder, &t.input.done_folder, &t.input.error_folder, &t.outputs[0].folder];
    assert!(folders.iter().all(|f| Path::new(f).is_absolute() && Path::new(f).is_dir()), "{folders:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn files_of_older_versions_are_taken_over() {
    let d = temp_dir("old");
    let old = json!([{ "id": "tA", "name": "Alt", "enabled": true, "schedule": { "startType": "everyMinute" },
        "open": { "folderPath": d.join("in").display().to_string(), "postProcessAction": "nothing" },
        "process": { "languages": ["deu"] },
        "saveSteps": [{ "uid": "s1", "exportFormat": "pdf", "savePath": d.join("out").display().to_string(), "exportName": "[F]" }] }]);
    std::fs::write(d.join("tasks.json"), old.to_string()).unwrap();
    std::fs::write(d.join("settings.json"), r#"{"processorCount":0,"settingsVersion":1,"fileStableSecs":5}"#).unwrap();
    std::fs::write(d.join("state.json"), r#"{"tA":{"counter":3,"processed":["/in/a|1|1"],"heldFiles":{"/in/c|3|3":{"attempts":1}}}}"#).unwrap();
    std::fs::create_dir_all(d.join("processed-lists")).unwrap();
    std::fs::write(list_path(&d, "tA"), r#"["/in/b|2|2"]"#).unwrap();
    let m = Manager::load(d.clone()).unwrap();
    let t = m.get("tA").unwrap();
    assert!(t.enabled && m.warnings().is_empty() && t.outputs[0].name == "{name}");
    assert_eq!((m.settings().language.as_str(), m.settings().settle_secs), ("de", 5));
    i18n::set("en");
    assert_eq!(read(d.join("tasks.json.before-0.2")), old.to_string(), "kept for going back");
    assert!(read(d.join("tasks.json")).contains("\"when\": \"arrival\""));
    let state = read(d.join("state.json"));
    assert!(!state.contains("processed") && state.contains("heldFiles") && state.contains("\"counter\": 3"));
    // Processed files are known, also after the next start, when only the database has them.
    std::fs::remove_file(list_path(&d, "tA")).unwrap();
    drop(m);
    let m = Manager::load(d.clone()).unwrap();
    i18n::set("en");
    assert!(m.lock().processed["tA"].contains("/in/a|1|1") && m.lock().processed["tA"].contains("/in/b|2|2"));
    // The page asks for the tasks all the time: no long lists go out with them.
    let view = serde_json::to_string(&m.list()).unwrap();
    assert!(!view.contains("/in/a") && !view.contains("/in/c"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn only_what_changed_is_written() {
    let d = temp_dir("dirty");
    let m = Manager::load(d.clone()).unwrap();
    std::fs::write(d.join("state.json"), "{}").unwrap();
    std::fs::write(d.join("tasks.json"), "[]").unwrap();
    m.set_settings(Settings { attempts: 7, ..m.settings() }).unwrap();
    assert_eq!((read(d.join("state.json")), read(d.join("tasks.json"))), ("{}".into(), "[]".into()));
    assert!(read(d.join("settings.json")).contains("\"attempts\": 7"));
    m.delete(&m.list()[0].task.id).unwrap();
    assert_eq!(read(d.join("tasks.json")).trim(), "[]");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn storage_errors_are_visible_and_retryable() {
    let d = temp_dir("storage");
    let m = Manager::load(d.clone()).unwrap();
    let blocked = d.join("settings.tmp");
    std::fs::create_dir(&blocked).unwrap();
    assert!(m.set_settings(m.settings()).is_err());
    assert!(m.storage().is_err() && !m.warnings().is_empty());
    std::fs::remove_dir(blocked).unwrap();
    m.save();
    assert!(m.storage().is_ok());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn processed_list_keeps_order_and_format() {
    let old: Vec<String> = (0..5).map(|i| format!("/in/f{i}.tif|10|{i}")).collect();
    let json = serde_json::to_string(&old).unwrap();
    let mut l: ProcessedList = serde_json::from_str(&json).unwrap();
    assert!(l.contains("/in/f3.tif|10|3") && !l.contains("/in/f9.tif|10|9"));
    assert!(!l.insert(old[1].clone()), "a known key keeps its place");
    assert_eq!(serde_json::to_string(&l).unwrap(), json);
}

// -------------------------------------------------------------------- tasks

#[test]
fn problems_name_the_field() {
    let d = temp_dir("validate");
    let m = Manager::load(d.clone()).unwrap();
    let good = task(&d, "Scans");
    assert_eq!(m.validate(&good), []);
    let mut t = Task { name: " my scans ".into(), ..good.clone() };
    t.start = Start { when: When::Weekly, days: [false; 7], time: "25:00".into(), ..Start::default() };
    t.processing.languages.clear();
    t.outputs[0].name = "{name}_{nmae}".into();
    t.outputs[0].pdf.archive = true;
    t.outputs[0].pdf.password = "x".into();
    assert_eq!(fields(&m.validate(&t)), ["name", "start.time", "start.days", "processing.languages", "outputs.0.name", "outputs.0.pdf.password"]);
    // Folders that would go round in circles.
    let mut t = good.clone();
    t.input.error_folder = format!("{}/", t.input.folder);
    t.input.done_folder.clear();
    t.outputs[0].folder = Path::new(&t.input.folder).join("nested").join("..").display().to_string();
    assert_eq!(fields(&m.validate(&t)), ["input.doneFolder", "input.errorFolder", "outputs.0.folder"]);
    t = good;
    t.outputs[0].folder = Path::new(&t.input.folder).join("nested").join("output").display().to_string();
    assert_eq!(m.validate(&t), [], "not looked into without subfolders");
    t.input.subfolders = true;
    assert_eq!(fields(&m.validate(&t)), ["outputs.0.folder"]);
    let _ = std::fs::remove_dir_all(&d);
}

fn secret_task(m: &Manager) -> Task {
    let mut t = task(&m.data_dir, "Secret");
    let with = |p: &str| {
        let mut o = t.outputs[0].clone();
        o.pdf.password = p.into();
        o
    };
    t.outputs = vec![with("first-one"), with("second-one")];
    m.upsert(t).unwrap()
}

#[test]
fn passwords_never_leave_and_follow_their_output() {
    let d = temp_dir("secrets");
    let m = Manager::load(d.clone()).unwrap();
    let stored = secret_task(&m);
    let shown = m.list().into_iter().find(|v| v.task.id == stored.id).unwrap().task;
    assert_eq!(shown.outputs[1].pdf.password, SECRET_MASK);
    assert!(!serde_json::to_string(&m.list()).unwrap().contains("second-one"));
    assert!(!serde_json::to_string(&stored.without_secrets()).unwrap().contains("first-one"));

    // The editor removes the first output and saves the rest unchanged.
    let mut edit = stored.masked();
    edit.outputs.remove(0);
    let id = m.upsert(edit).unwrap().id;
    let back = m.get(&id).unwrap();
    assert_eq!((back.outputs.len(), back.outputs[0].pdf.password.as_str()), (1, "second-one"), "matched by output, not by position");

    // A partly deleted mask is refused, a new password replaces the old one.
    let mut edit = back.masked();
    edit.outputs[0].pdf.password = "\u{2022}\u{2022}\u{2022}".into();
    assert_eq!(fields(&m.upsert(edit.clone()).unwrap_err()), ["outputs.0.pdf.password"]);
    edit.outputs[0].pdf.password = "new".into();
    m.upsert(edit).unwrap();
    assert_eq!(m.get(&id).unwrap().outputs[0].pdf.password, "new");

    // Saving over a task that was deleted meanwhile must not drop the password silently.
    let mut gone = back.masked();
    gone.id = "tGone".into();
    assert!(fields(&m.upsert(gone).unwrap_err()).contains(&"outputs.0.pdf.password"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn imported_and_copied_tasks_stay_off() {
    let d = temp_dir("import");
    let m = Manager::load(d.clone()).unwrap();
    let mut t = secret_task(&m);
    t.enabled = true;
    let (new, note) = m.import(json!(t.without_secrets())).unwrap();
    assert!(!new.enabled && new.id != t.id && note.is_none());
    assert_eq!(new.name, "Secret (2)");
    let (old, note) = m.import(json!({ "name": "Old", "open": { "folderType": "ftp", "ftpHost": "nas" }, "saveSteps": [] })).unwrap();
    assert!(note.unwrap().contains("nas"));
    assert!(fields(&m.run_now(&old.id).unwrap_err()).contains(&"input.folder"));
    assert!(m.import(json!({ "name": "a shopping list" })).is_err() && m.import(json!([])).is_err());
    let c = m.copy(&t.id).unwrap();
    assert!(!c.enabled && c.name == "Secret (copy)" && c.outputs[0].pdf.password == "first-one");
    assert_eq!(m.copy(&t.id).unwrap().name, "Secret (copy 2)");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn simultaneous_documents_follow_the_settings() {
    let d = temp_dir("slots");
    let m = Manager::load(d.clone()).unwrap();
    assert_eq!(m.doc_slots.available_permits(), 1);
    m.set_settings(Settings { parallel: 6, ..m.settings() }).unwrap();
    assert_eq!(m.doc_slots.available_permits(), 6);
    m.set_settings(Settings { parallel: 2, ..m.settings() }).unwrap();
    assert_eq!(m.doc_slots.available_permits(), 2);
    // Out of range from the API: limited, no panic, the service still starts.
    m.set_settings(Settings { parallel: usize::MAX, ..m.settings() }).unwrap();
    let limit = m.settings().parallel;
    assert!((2..100).contains(&limit));
    drop(m);
    assert_eq!(Manager::load(d.clone()).unwrap().doc_slots.available_permits(), limit);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn notices_keep_their_numbers() {
    let d = temp_dir("notices");
    let m = Manager::load(d.clone()).unwrap();
    for i in 0..60 {
        m.lock().notice("t", format!("n{i}"), "ok");
    }
    let n = m.notices();
    assert_eq!((n.len(), n[0].id, n[49].id), (50, 11, 60), "the page sees new ones although the list stays at 50");
    let _ = std::fs::remove_dir_all(&d);
}

// -------------------------------------------------------------------- crash and shutdown

#[test]
fn queue_recovers_and_holds_ambiguous_documents() {
    let d = temp_dir("crash");
    let m = Manager::load(d.clone()).unwrap();
    let task = m.list()[0].task.clone();
    let id = &task.id;
    m.run_now(id).unwrap();
    let state = TaskState { counter: 42, ..Default::default() };
    let r = engine::DocResult { pages: 3, outputs: vec![d.join("ok.pdf")], words: 12, uncertain_words: 2, ..Default::default() };
    m.journal.begin(id, &["first".into()], &state).unwrap();
    m.journal.record(&task, "first.pdf", &r, 150, Some((&state, &["first".into()]))).unwrap();
    m.journal.begin(id, &["/in/pending.pdf|1|2".into()], &state).unwrap();
    drop(m);
    let m = Manager::load(d.clone()).unwrap();
    {
        let g = m.lock();
        assert!(g.rt[id].queued && g.rt[id].manual);
        assert!(g.processed[id].contains("first"));
        assert_eq!(g.states[id].counter, 42);
    }
    let held = m.held();
    assert_eq!((held.len(), held[0].name.as_str(), held[0].uncertain), (1, "pending.pdf", false));
    // Nothing starts by itself after the crash, also not after another restart.
    assert!(m.is_paused() && m.paused().unwrap().contains("paused") && m.run_now(id).is_err());
    m.tick();
    assert!(m.lock().rt[id].queued);
    drop(m);
    let m = Manager::load(d.clone()).unwrap();
    assert!(m.is_paused());
    m.resume().unwrap();
    assert!(!m.is_paused() && m.paused().is_none());
    assert_eq!(m.journal.dashboard("first", false, 0).unwrap()["rows"][0]["pages"], 3);
    assert!(m.journal.dashboard("", true, 0).unwrap()["rows"].as_array().unwrap().is_empty());
    m.stop(id).unwrap();
    m.release(id, &held[0].key, false).unwrap();
    drop(m);
    let m = Manager::load(d.clone()).unwrap();
    assert!(m.lock().queue.is_empty() && !m.is_paused() && m.held().is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn upload_queue_masks_secrets_and_tracks_start() {
    let d = temp_dir("upload-queue");
    let m = Manager::load(d.clone()).unwrap();
    let mut t = m.list()[0].task.clone();
    t.outputs[0].pdf.password = "do-not-store".into();
    m.journal.queue_upload("j123", "scan.pdf", &t, false).unwrap();
    drop(m);
    let m = Manager::load(d.clone()).unwrap();
    let rows = m.journal.uploads().unwrap();
    assert!(!rows[0].config.contains("do-not-store") && !rows[0].started);
    m.journal.start_upload("j123").unwrap();
    assert!(m.journal.start_upload("j123").is_err());
    assert!(m.journal.uploads().unwrap()[0].started && !m.is_paused());
    drop(m);
    let m = Manager::load(d.clone()).unwrap();
    assert!(m.is_paused(), "interrupted during the upload's document");
    // Ended on purpose: goes on by itself, but only once.
    m.journal.mark_stopped().unwrap();
    drop(m);
    let m = Manager::load(d.clone()).unwrap();
    assert!(!m.is_paused());
    drop(m);
    let m = Manager::load(d.clone()).unwrap();
    assert!(m.is_paused());
    // Uploads of this run are left alone, entries that cannot be continued do not block.
    m.journal.queue_upload("j124", "new.pdf", &t, false).unwrap();
    let foreign = crate::journal::Upload { id: "../x".into(), name: "x.pdf".into(), config: "{".into(), keep: true, started: false };
    m.left_uploads.lock().unwrap().push_front(foreign);
    m.resume().unwrap();
    assert!(!m.is_paused());
    let rows = m.journal.uploads().unwrap();
    assert!(rows.len() == 1 && rows[0].id == "j124");
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn stopping_refuses_new_work_and_saves() {
    let d = temp_dir("stop");
    let m = Manager::load(d.clone()).unwrap();
    let id = m.list()[0].task.id.clone();
    m.lock().settings.attempts = 9;
    m.lock().dirty.settings = true;
    assert!(m.shutdown(Duration::from_secs(5)).await, "nothing runs, so it ends at once");
    assert!(read(d.join("settings.json")).contains("\"attempts\": 9"), "saved on the way out");
    assert!(m.run_now(&id).unwrap_err()[0].text.contains("shutting down"));
    assert!(m.prepare_single(None, "scan.pdf").is_err());
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_finishes_the_running_document_and_leaves_the_rest() {
    let d = temp_dir("drain");
    let m = Manager::load(d.clone()).unwrap();
    m.set_settings(Settings { settle_secs: 1, ..m.settings() }).unwrap();
    let mut t = task(&d, "Break");
    t.input.originals = Originals::Keep;
    let out = PathBuf::from(&t.outputs[0].folder);
    let first = page(Path::new(&t.input.folder), "page00.png");
    for i in 1..40 {
        std::fs::copy(&first, first.with_file_name(format!("page{i:02}.png"))).unwrap();
    }
    let id = m.upsert(t).unwrap().id;
    m.run_now(&id).unwrap();
    until(&m, || !listed(&out).is_empty()).await;
    assert!(m.shutdown(Duration::from_secs(60)).await, "the running document finishes in time");
    assert!(!m.is_running(&id));
    let written = listed(&out);
    assert!(written.len() < 40, "stopped part way: {} of 40 written", written.len());
    assert!(written.iter().all(|n| n.ends_with(".pdf") && !n.starts_with(".ohf-")), "only complete files: {written:?}");
    let log = m.log_text(&id, &m.logs(&id)[0]).unwrap();
    assert!(log.contains("after the next start"), "{log}");
    // Nothing new starts any more.
    m.tick();
    assert!(!m.is_running(&id));
    let _ = std::fs::remove_dir_all(&d);
}

// -------------------------------------------------------------------- files arriving

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_files_are_noticed_and_only_complete_ones_processed() {
    let d = temp_dir("arrival");
    let m = Manager::load(d.clone()).unwrap();
    m.set_settings(Settings { settle_secs: 1, ..m.settings() }).unwrap();
    let mut t = task(&d, "Arrival");
    t.enabled = true;
    let (input, out, done) = (PathBuf::from(&t.input.folder), PathBuf::from(&t.outputs[0].folder), PathBuf::from(&t.input.done_folder));
    let id = m.upsert(t).unwrap().id;
    let view = |m: &Arc<Manager>| m.list().into_iter().find(|v| v.task.id == id).unwrap();
    until(&m, || m.lock().rt[&id].look_at.is_some()).await;

    // A scanner that writes slowly: nothing happens before the file is complete.
    let whole = std::fs::read(page(&d, "source.png")).unwrap();
    let (a, b) = whole.split_at(whole.len() / 2);
    let target = input.join("slow.png");
    let t0 = Instant::now();
    std::fs::write(&target, a).unwrap();
    until(&m, || view(&m).pending == 1).await;
    assert!(t0.elapsed() < Duration::from_secs(10), "noticed by the event, not by the regular look: {:?}", t0.elapsed());
    let t1 = Instant::now();
    until(&m, || t1.elapsed() > Duration::from_secs(3)).await;
    assert!(listed(&out).is_empty() && view(&m).pending == 1, "half a file is not touched");
    std::fs::OpenOptions::new().append(true).open(&target).and_then(|mut f| std::io::Write::write_all(&mut f, b)).unwrap();
    let t0 = Instant::now();
    until(&m, || listed(&done) == ["slow.png"] && !m.is_running(&id)).await;
    assert!(t0.elapsed() >= Duration::from_millis(900), "seen unchanged for as long as set");
    assert_eq!(listed(&out), ["slow.pdf"]);
    let v = view(&m);
    assert_eq!((v.last.unwrap().files, v.pending), (1, 0));
    assert_eq!(m.notices().last().unwrap().level, "warn", "there is no text on the page");

    // Stopping a task that waits for files switches it off, otherwise it would start again.
    assert!(m.stop(&id).unwrap());
    assert!(!m.get(&id).unwrap().enabled);
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_document_that_keeps_failing_is_set_aside() {
    let d = temp_dir("failing");
    let m = Manager::load(d.clone()).unwrap();
    m.set_settings(Settings { settle_secs: 1, attempts: 1, ..m.settings() }).unwrap();
    let mut t = task(&d, "Failing");
    t.input.error_folder.clear();
    // Ends like a PDF, but is none.
    std::fs::write(Path::new(&t.input.folder).join("bad.pdf"), "%PDF-1.7 nothing in here %%EOF").unwrap();
    let failed = d.join("failed");
    let t = m.upsert(t).unwrap();
    let last = |m: &Arc<Manager>| m.list().into_iter().find(|v| v.task.id == t.id).unwrap().last.map(|l| l.result);
    m.run_now(&t.id).unwrap();
    until(&m, || last(&m) == Some(RunResult::Failed)).await;
    // Without a folder for failed files it waits for a decision.
    let held = m.held();
    assert_eq!((held.len(), held[0].name.as_str(), held[0].uncertain), (1, "bad.pdf", false));
    assert!(held[0].reason.contains("Failed 1 times"), "{}", held[0].reason);
    m.run_now(&t.id).unwrap();
    until(&m, || last(&m) == Some(RunResult::NothingDone)).await;
    // With one it goes there.
    m.upsert(Task { input: Input { error_folder: failed.display().to_string(), ..t.input.clone() }, ..t.clone() }).unwrap();
    m.release(&t.id, &held[0].key, false).unwrap();
    assert!(m.release(&t.id, &held[0].key, false).is_err(), "no longer held");
    m.run_now(&t.id).unwrap();
    until(&m, || listed(&failed) == ["bad.pdf"] && !m.is_running(&t.id)).await;
    assert!(m.held().is_empty() && listed(Path::new(&t.input.folder)).is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

/// A network share that is not connected: its folder is missing. Nothing is written to the
/// place where it would be, and nothing counts as failed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_output_folder_only_delays() {
    let d = temp_dir("no-output");
    let m = Manager::load(d.clone()).unwrap();
    m.set_settings(Settings { settle_secs: 1, attempts: 1, ..m.settings() }).unwrap();
    let mut t = task(&d, "Waiting");
    t.enabled = true;
    let (input, out) = (PathBuf::from(&t.input.folder), PathBuf::from(&t.outputs[0].folder));
    let id = m.upsert(t).unwrap().id;
    std::fs::remove_dir_all(&out).unwrap();
    page(&input, "scan.png");
    let view = |m: &Arc<Manager>| m.list().into_iter().find(|v| v.task.id == id).unwrap();
    until(&m, || view(&m).trouble.is_some()).await;
    let t0 = Instant::now();
    until(&m, || t0.elapsed() > Duration::from_secs(3)).await;
    assert!(view(&m).trouble.unwrap().contains(&out.display().to_string()) && !out.exists());
    assert!(view(&m).last.is_none() && m.held().is_empty() && listed(&input).contains(&"scan.png".to_string()));
    assert!(m.run_now(&id).is_err(), "says so at once when started by hand");
    std::fs::create_dir_all(&out).unwrap();
    until(&m, || listed(&out) == ["scan.pdf"] && !m.is_running(&id)).await;
    assert!(view(&m).trouble.is_none());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn numbers_are_given_once_and_only_when_used() {
    let d = temp_dir("numbers");
    let m = Manager::load(d.clone()).unwrap();
    let mut t = task(&d, "Numbers");
    assert_eq!((m.next_number(&t, 7), m.next_number(&t, 7)), (7, 7), "the name has no number");
    t.outputs[0].name = "{number}_{name}".into();
    assert_eq!((m.next_number(&t, 7), m.next_number(&t, 7), m.next_number(&t, 7)), (8, 9, 10));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_task_switched_off_by_the_update_does_not_run() {
    let d = temp_dir("dropped-queue");
    let old = |kind: &str| json!([{ "id": "tA", "name": "Alt", "enabled": true, "open": { "folderType": kind, "folderPath": d.join("in").display().to_string(), "postProcessAction": "nothing" },
        "saveSteps": [{ "uid": "s1", "exportFormat": "pdf", "savePath": d.join("out").display().to_string() }] }]).to_string();
    ["in", "out"].iter().for_each(|f| std::fs::create_dir_all(d.join(f)).unwrap());
    std::fs::write(d.join("tasks.json"), old("local")).unwrap();
    let m = Manager::load(d.clone()).unwrap();
    m.run_now("tA").unwrap();
    m.journal.begin("tA", &[], &TaskState::default()).unwrap();
    drop(m);
    std::fs::write(d.join("tasks.json"), old("ftp")).unwrap();
    let m = Manager::load(d.clone()).unwrap();
    assert!(!m.get("tA").unwrap().enabled && m.lock().queue.is_empty());
    drop(m);
    assert!(Manager::load(d.clone()).unwrap().lock().queue.is_empty(), "also not later");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_document_held_back_is_not_a_failure() {
    let d = temp_dir("not-failed");
    let m = Manager::load(d.clone()).unwrap();
    let t = m.upsert(task(&d, "Letters")).unwrap();
    let r = engine::DocResult { pages: 1, warnings: 1, review: Some("unsure".into()), ..Default::default() };
    m.journal.record(&t, "a.pdf", &r, 5, None).unwrap();
    m.journal.record(&t, "b.pdf", &engine::DocResult { errors: 1, ..Default::default() }, 5, None).unwrap();
    let all = m.journal.dashboard("", false, 0).unwrap();
    assert_eq!((&all["rows"][1]["status"], &all["today"]["errors"]), (&"review".into(), &1.into()));
    assert_eq!(m.journal.dashboard("", true, 0).unwrap()["rows"].as_array().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_folder_that_is_one_document_is_released_as_a_whole() {
    let d = temp_dir("release");
    let m = Manager::load(d.clone()).unwrap();
    let mut t = task(&d, "Books");
    t.input.combine = Combine::Folder;
    let t = m.upsert(t).unwrap();
    let key = |n: &str| format!("{}|1|2", Path::new(&t.input.folder).join("book").join(n).display());
    let held = |reason: &str| HeldFile { hold: true, uncertain: true, reason: reason.into(), ..Default::default() };
    let files = [(key("1.png"), held("a")), (key("2.png"), held("a"))];
    m.lock().states.insert(t.id.clone(), TaskState { held_files: files.into(), ..Default::default() });
    let rows = m.held();
    assert_eq!((rows.len(), rows[0].name.as_str(), rows[0].uncertain), (1, "book", true));
    m.release(&t.id, &rows[0].key, true).unwrap();
    assert!(m.held().is_empty());
    assert!(m.lock().states[&t.id].held_files.values().all(|h| h.accepted && !h.hold));
    let _ = std::fs::remove_dir_all(&d);
}

// -------------------------------------------------------------------- single files

#[test]
fn uploads_are_checked_before_they_are_received() {
    let d = temp_dir("upload");
    let m = Manager::load(d.clone()).unwrap();
    assert!(m.prepare_single(None, "").is_err());
    assert!(m.prepare_single(None, "list.exe").unwrap_err().contains(".exe"));
    assert!(m.prepare_single(Some("none"), "scan.pdf").is_err());
    // The client goes away during the upload: the request (and with it the upload) is dropped.
    let up = m.prepare_single(None, "..\\..\\scan.pdf").unwrap();
    assert!(up.path.starts_with(d.join("jobs")), "the name cannot leave the job folder");
    let dir = up.path.parent().unwrap().parent().unwrap().to_path_buf();
    std::fs::write(&up.path, "half").unwrap();
    drop(up);
    assert!(!dir.exists(), "an aborted upload leaves nothing behind");
    // Left by a service that was ended during an upload: removed at the next start, while
    // finished jobs keep their results.
    let jobs = d.join("jobs");
    for (name, log) in [("j1", None), ("j2", Some("log.txt")), ("j3", Some("protokoll.txt"))] {
        std::fs::create_dir_all(jobs.join(name).join("in")).unwrap();
        if let Some(log) = log {
            std::fs::write(jobs.join(name).join(log), "ok").unwrap();
        }
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(7200);
        #[cfg(windows)]
        let dir = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().write(true).custom_flags(0x0200_0000).open(jobs.join(name)) // FILE_FLAG_BACKUP_SEMANTICS
        };
        #[cfg(not(windows))]
        let dir = std::fs::File::open(jobs.join(name));
        dir.and_then(|f| f.set_modified(long_ago)).unwrap();
    }
    let fresh = m.prepare_single(None, "new.pdf").unwrap();
    m.sweep_leftovers();
    assert_eq!(listed(&jobs).iter().filter(|n| n.len() == 2).collect::<Vec<_>>(), ["j2", "j3"]);
    assert!(fresh.path.parent().unwrap().is_dir(), "an upload in progress stays");
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn a_start_missed_while_the_service_was_off_is_made_up_for_once() {
    let d = temp_dir("missed");
    let noted = |m: &Manager, id: &str| m.lock().states[id].next_start;
    let mut t = task(&d, "Weekly");
    t.start = Start { when: When::Weekly, time: "09:00".into(), ..Start::default() };
    let m = Manager::load(d.clone()).unwrap();
    let id = m.store(t).unwrap().id;
    m.set_enabled(&id, true).unwrap();
    m.tick();
    let next = noted(&m, &id).expect("noted");
    assert!(next > Local::now().timestamp() && !m.is_running(&id));
    assert!(read(d.join("state.json")).contains(&next.to_string()), "saved at once");

    // Off since before the start of a week ago.
    let past = schedule::next_start(&m.get(&id).unwrap().start, Local::now() - chrono::Duration::days(7)).unwrap().timestamp();
    let long_off = |m: Arc<Manager>| {
        let mut g = m.lock();
        g.states.get_mut(&id).unwrap().next_start = Some(past);
        g.dirty.state = true;
        drop(g);
        m.save();
    };
    long_off(m);
    let m = Manager::load(d.clone()).unwrap();
    m.tick();
    assert!(m.is_running(&id), "made up for");
    until(&m, || !m.is_running(&id)).await;
    assert_eq!(noted(&m, &id), Some(next), "the run keeps the new time");
    m.tick();
    assert!(!m.is_running(&id), "only once");

    // Switched off meanwhile: what was planned then no longer counts.
    m.set_enabled(&id, false).unwrap();
    long_off(m);
    let m = Manager::load(d.clone()).unwrap();
    m.set_enabled(&id, true).unwrap();
    m.tick();
    assert!(!m.is_running(&id));
    let _ = std::fs::remove_dir_all(&d);
}
