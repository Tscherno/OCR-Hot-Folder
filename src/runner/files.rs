//! The JSON files of the service: tasks, settings and what is known about the tasks.
//! A file that cannot be read is never silently replaced, it is copied aside first.

use super::ts;
use crate::model::*;
use crate::{migrate, tr};
use chrono::Local;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Everything read at the start.
pub struct Stored {
    pub settings: Settings,
    pub tasks: Vec<Task>,
    pub states: HashMap<String, TaskState>,
    pub lists: HashMap<String, ProcessedList>,
    /// What the person should know about it.
    pub warnings: Vec<String>,
    /// Tasks of an older version that have to be checked by a person first.
    pub switched_off: HashSet<String>,
}

/// `None`: there is no such file yet.
fn read(p: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(p) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => {
            let p = p.display();
            Err(tr!("{p} cannot be read: {e}", "{p} kann nicht gelesen werden: {e}"))
        }
    }
}

fn copy_aside(p: &Path, suffix: &str) -> Result<PathBuf, String> {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("file.json");
    let copy = p.with_file_name(format!("{name}.{suffix}"));
    std::fs::copy(p, &copy).map_err(|e| {
        let (p, copy) = (p.display(), copy.display());
        tr!("{p} could not be copied to {copy}: {e}", "{p} konnte nicht nach {copy} kopiert werden: {e}")
    })?;
    Ok(copy)
}

/// Copy a damaged file aside and say so.
fn damaged(p: &Path, error: &str, consequence: String) -> Result<String, String> {
    let copy = copy_aside(p, &format!("bad-{}", Local::now().format("%Y%m%d-%H%M%S")))?;
    let (p, copy) = (p.display(), copy.display());
    let text = tr!(
        "{p} was damaged ({error}) and has been kept as {copy}. {consequence}",
        "{p} war beschädigt ({error}) und wurde als {copy} aufgehoben. {consequence}"
    );
    eprintln!("{}", crate::i18n::warning(&text));
    Ok(text)
}

/// Read everything. Fails only if a damaged file cannot be copied aside: writing would then
/// destroy it.
pub fn load(dir: &Path, first_task: impl FnOnce() -> Task) -> Result<Stored, String> {
    let mut warnings = Vec::new();

    // The settings first, they decide the language of all messages.
    let p = dir.join("settings.json");
    let mut settings = Settings::default();
    if let Some(text) = read(&p)? {
        let value: Result<Value, String> = serde_json::from_str(&text).map_err(|e| e.to_string());
        match value.and_then(migrate::settings) {
            Ok(s) => settings = s,
            Err(e) => warnings.push(damaged(&p, &e, tr!("The default settings apply.", "Es gelten die Standardeinstellungen."))?),
        }
    }
    crate::i18n::set(&settings.language);

    let p = dir.join("tasks.json");
    let mut tasks = Vec::new();
    let mut switched_off = HashSet::new();
    match read(&p)? {
        None => tasks.push(first_task()),
        Some(text) => {
            let mut error = None;
            let values = serde_json::from_str::<Vec<Value>>(&text).unwrap_or_else(|e| {
                error = Some(e.to_string());
                Vec::new()
            });
            if values.iter().any(migrate::is_old) {
                copy_aside(&p, "before-0.2")?;
            }
            for v in values {
                match migrate::task(v) {
                    Ok((t, note)) => {
                        if note.is_some() {
                            switched_off.insert(t.id.clone());
                        }
                        tasks.push(t);
                        warnings.extend(note);
                    }
                    Err(e) => error = Some(e),
                }
            }
            if let Some(e) = error {
                let n = tasks.len();
                warnings.push(damaged(&p, &e, tr!("Tasks that could still be read: {n}.", "Noch lesbare Aufgaben: {n}."))?);
            }
        }
    }

    let again = || {
        tr!(
            "Tasks that leave the originals in place may process files a second time.",
            "Aufgaben, die die Originale liegen lassen, verarbeiten Dateien unter Umständen ein zweites Mal."
        )
    };
    let p = dir.join("state.json");
    let mut states: HashMap<String, TaskState> = HashMap::new();
    if let Some(text) = read(&p)? {
        let mut error = None;
        let map = serde_json::from_str::<serde_json::Map<String, Value>>(&text).unwrap_or_else(|e| {
            error = Some(e.to_string());
            Default::default()
        });
        for (id, v) in map {
            match serde_json::from_value(v) {
                Ok(s) => {
                    states.insert(id, s);
                }
                Err(e) => error = Some(e.to_string()),
            }
        }
        if let Some(e) = error {
            warnings.push(damaged(&p, &e, again())?);
        }
    }

    // Lists of processed files: once in state.json, then one file per task. They are only
    // read to be taken over into the database.
    let mut lists = HashMap::new();
    for t in &tasks {
        let p = list_path(dir, &t.id);
        let mut list = ProcessedList::default();
        if let Some(text) = read(&p)? {
            match serde_json::from_str(&text) {
                Ok(l) => list = l,
                Err(e) => warnings.push(damaged(&p, &e.to_string(), again())?),
            }
        }
        if let Some(s) = states.get_mut(&t.id) {
            list.absorb(std::mem::take(&mut s.processed));
        }
        lists.insert(t.id.clone(), list);
    }
    Ok(Stored { settings, tasks, states, lists, warnings, switched_off })
}

/// Where versions before 0.2 kept a task's list of processed files. Ids from a hand-edited
/// tasks.json are encoded so that they cannot leave the folder.
pub fn list_path(dir: &Path, id: &str) -> PathBuf {
    let plain = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    let name: String = if plain { id.to_string() } else { id.bytes().map(|b| format!("{b:02x}")).collect() };
    dir.join("processed-lists").join(format!("{name}.json"))
}

/// Write a JSON file so that a crash or power cut leaves either the old or the new file:
/// write a temporary file, flush it to the disk, then rename it over the old one.
pub fn write(p: &Path, value: &impl Serialize) -> bool {
    use std::io::Write;
    let tmp = p.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        // The files hold passwords: only the service user may read them.
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = serde_json::to_vec_pretty(value).map_err(std::io::Error::other).and_then(|bytes| {
        let mut f = options.open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()
    });
    match written.and_then(|()| std::fs::rename(&tmp, p)) {
        Ok(()) => true,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            let (now, p) = (ts(), p.display());
            eprintln!("{now} {}", tr!("{p} cannot be saved: {e}", "{p} kann nicht gespeichert werden: {e}"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_file_names_stay_in_their_folder() {
        let d = Path::new("/data");
        assert_eq!(list_path(d, "t2026_x-1"), d.join("processed-lists").join("t2026_x-1.json"));
        assert_eq!(list_path(d, "../x"), d.join("processed-lists").join("2e2e2f78.json"));
    }
}
