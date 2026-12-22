//! Output files appear only when complete. They are written under a hidden temporary
//! name in the target folder, flushed to the disk and then renamed to their final name.
//! The final name is chosen only at that moment, under a process-wide lock, so parallel
//! runs never pick the same name and never overwrite each other's files.

use crate::{naming, tr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

static COMMIT: Mutex<()> = Mutex::new(());

/// Temporary files: hidden (leading dot, skipped when folders are read) and not of any
/// input type.
const TMP_PREFIX: &str = ".ohf-";
const TMP_SUFFIX: &str = ".part";

/// Held while a final name is chosen and taken (also for originals moved aside).
pub fn commit_lock() -> MutexGuard<'static, ()> {
    COMMIT.lock().unwrap_or_else(|e| e.into_inner())
}

fn tmp_name() -> String {
    let mut r = [0u8; 6];
    let _ = getrandom::fill(&mut r);
    let hex: String = r.iter().map(|b| format!("{b:02x}")).collect();
    format!("{TMP_PREFIX}{hex}{TMP_SUFFIX}")
}

fn is_tmp_name(name: &str) -> bool {
    name.len() == TMP_PREFIX.len() + 12 + TMP_SUFFIX.len()
        && name.starts_with(TMP_PREFIX)
        && name.ends_with(TMP_SUFFIX)
        && name[TMP_PREFIX.len()..TMP_PREFIX.len() + 12].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Removes the temporary file unless it was published (errors, panics).
struct TmpGuard<'a> {
    path: &'a Path,
    armed: bool,
}

impl Drop for TmpGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

/// Virus scanners and indexers on Windows briefly hold new files open.
fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && tries < 4 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

/// Write `dir/name.ext` (or "name (n).ext" when taken): `fill` writes the content to the
/// path it is given; the file appears under its final name only once it is complete.
pub fn write_unique(dir: &Path, name: &str, ext: &str, fill: impl FnOnce(&Path) -> Result<(), String>) -> Result<PathBuf, String> {
    write_with(dir, || naming::unique_path(dir, name, ext), fill)
}

/// Like `write_unique`, with the final name chosen by `choose` (called under the lock, so
/// it can test which names are free).
pub fn write_with(dir: &Path, choose: impl FnOnce() -> PathBuf, fill: impl FnOnce(&Path) -> Result<(), String>) -> Result<PathBuf, String> {
    let tmp = dir.join(tmp_name());
    let mut guard = TmpGuard { path: &tmp, armed: true };
    fill(&tmp)?;
    share_like(&tmp, dir);
    flush(&tmp).map_err(|e| e.to_string())?;
    let _commit = commit_lock();
    let target = choose();
    rename_retry(&tmp, &target).map_err(|e| {
        let target = target.display();
        tr!("{target} cannot be created: {e}", "{target} kann nicht angelegt werden: {e}")
    })?;
    guard.armed = false;
    #[cfg(unix)]
    {
        // Make the new directory entry itself durable.
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(target)
}

/// Who may write in a folder may also change what the service puts there: on a network
/// share the results would otherwise belong to the service alone. Rights are only added,
/// and only for those who may read already.
#[cfg(unix)]
fn share_like(new: &Path, folder: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.permissions().mode());
    let (own, around) = (mode(new), mode(folder));
    // "Sticky" folders such as /tmp: everybody writes there, but only to their own files.
    if own & 0o200 == 0 || around & 0o1000 != 0 {
        return;
    }
    let wanted = own | ((own >> 1) & around & 0o022);
    if wanted != own {
        // Some network file systems have no such rights.
        let _ = std::fs::set_permissions(new, std::fs::Permissions::from_mode(wanted & 0o7777));
    }
}

#[cfg(not(unix))]
fn share_like(_: &Path, _: &Path) {}

/// Create a folder and the ones above it, writable for the same people as the folder they
/// are in.
pub fn create_folders(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let above = dir.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(above) = above {
        create_folders(above)?;
    }
    match std::fs::create_dir(dir) {
        Ok(()) => share_like(dir, above.unwrap_or(Path::new("."))),
        Err(_) if dir.is_dir() => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

/// Write the file's content through to the disk.
fn flush(tmp: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        // FlushFileBuffers needs a handle that may write; a copy of a read-only file is
        // read-only too (the published file does not need to be).
        let mut p = std::fs::metadata(tmp)?.permissions();
        if p.readonly() {
            p.set_readonly(false);
            std::fs::set_permissions(tmp, p)?;
        }
        std::fs::OpenOptions::new().write(true).open(tmp)?.sync_all()
    }
    #[cfg(not(windows))]
    {
        std::fs::File::open(tmp)?.sync_all()
    }
}

/// Copy the content of `src` into a new file `dst`: unlike `std::fs::copy` it takes
/// nothing else from the source (attributes, times, on Windows its permissions).
pub fn copy_contents(src: &Path, dst: &Path) -> Result<(), String> {
    let mut from = std::fs::File::open(src).map_err(|e| e.to_string())?;
    let mut to = std::fs::File::create(dst).map_err(|e| e.to_string())?;
    std::io::copy(&mut from, &mut to).map(|_| ()).map_err(|e| e.to_string())
}

/// Delete temporary files left by a run that was killed (power cut, SIGKILL). Only files
/// older than a minute: another instance may be writing to a shared folder right now. On
/// Windows a copy keeps its source's modification time, so the time it was created counts
/// as well.
pub fn sweep(dir: &Path, max_depth: usize) -> usize {
    let cutoff = SystemTime::now() - Duration::from_secs(60);
    let mut n = 0;
    for e in walkdir::WalkDir::new(dir).max_depth(max_depth).into_iter().filter_map(|e| e.ok()) {
        if !e.file_type().is_file() || !e.file_name().to_str().is_some_and(is_tmp_name) {
            continue;
        }
        let old = e.metadata().ok().and_then(|m| {
            let modified = m.modified().ok()?;
            if cfg!(windows) {
                Some(m.created().map_or(modified, |c| c.max(modified)))
            } else {
                Some(modified)
            }
        });
        let old = old.is_some_and(|t| t < cutoff);
        if old && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ocr-hotfolder-test-outfile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn leftovers(d: &Path) -> Vec<String> {
        std::fs::read_dir(d).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(TMP_SUFFIX)).collect()
    }

    #[cfg(unix)]
    #[test]
    fn new_files_and_folders_are_as_writable_as_the_folder_around() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let set = |p: &Path, mode: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
        let d = temp_dir("rights");
        let (folder, file) = (d.join("folder"), d.join("file"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&file, "x").unwrap();
        // The folder around; what a new folder and a new file get there.
        for (around, new_folder, new_file) in [(0o777, 0o777, 0o666), (0o775, 0o775, 0o664), (0o755, 0o755, 0o644), (0o1777, 0o755, 0o644)] {
            set(&d, around);
            set(&folder, 0o755);
            set(&file, 0o644);
            share_like(&folder, &d);
            share_like(&file, &d);
            assert_eq!((mode(&folder), mode(&file)), (new_folder, new_file), "{around:o}");
        }
        set(&d, 0o777);
        set(&file, 0o600);
        share_like(&file, &d);
        assert_eq!(mode(&file), 0o600, "nobody gains the right to read");
        let deep = d.join("a").join("b");
        create_folders(&deep).unwrap();
        create_folders(&deep).unwrap();
        let saved = write_unique(&deep, "scan", "pdf", |t| std::fs::write(t, "x").map_err(|e| e.to_string())).unwrap();
        assert_eq!((mode(deep.parent().unwrap()), mode(&deep), mode(&saved)), (0o777, 0o777, 0o666));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn parallel_writers_never_share_a_name() {
        let d = temp_dir("race");
        std::thread::scope(|s| {
            for t in 0..8 {
                let d = &d;
                s.spawn(move || {
                    for i in 0..25 {
                        write_unique(d, "scan", "pdf", |p| std::fs::write(p, format!("{t}-{i}")).map_err(|e| e.to_string())).unwrap();
                    }
                });
            }
        });
        let files: Vec<_> = std::fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).collect();
        assert_eq!(files.len(), 200);
        let mut contents: Vec<String> = files.iter().map(|f| std::fs::read_to_string(f.path()).unwrap()).collect();
        contents.sort();
        contents.dedup();
        assert_eq!(contents.len(), 200, "no file was overwritten");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn failed_or_panicking_writers_leave_nothing() {
        let d = temp_dir("fail");
        let e = write_unique(&d, "scan", "pdf", |p| {
            std::fs::write(p, "halb").unwrap();
            Err("kaputt".into())
        });
        assert!(e.is_err());
        let r = std::panic::catch_unwind(|| {
            let _ = write_unique(&d, "scan", "pdf", |p| {
                std::fs::write(p, "halb").unwrap();
                panic!("abgestürzt")
            });
        });
        assert!(r.is_err());
        assert!(std::fs::read_dir(&d).unwrap().next().is_none(), "{:?}", leftovers(&d));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn complete_file_under_its_final_name() {
        let d = temp_dir("ok");
        std::fs::write(d.join("scan.pdf"), "alt").unwrap();
        let p = write_unique(&d, "scan", "pdf", |t| {
            assert!(t.file_name().unwrap().to_str().unwrap().starts_with(".ohf-"));
            assert!(!d.join("scan (1).pdf").exists(), "final name only appears at the end");
            std::fs::write(t, "neu").map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(p, d.join("scan (1).pdf"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "neu");
        assert_eq!(std::fs::read_to_string(d.join("scan.pdf")).unwrap(), "alt");
        assert!(leftovers(&d).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sweep_removes_only_old_temporary_files() {
        let d = temp_dir("sweep");
        let old = d.join(".ohf-0123456789ab.part");
        let fresh = d.join(".ohf-ba9876543210.part");
        let other = d.join(".hidden.part");
        for p in [&old, &fresh, &other] {
            std::fs::write(p, "x").unwrap();
        }
        let long_ago = SystemTime::now() - Duration::from_secs(600);
        let f = std::fs::File::options().write(true).open(&old).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileTimesExt;
            f.set_times(std::fs::FileTimes::new().set_modified(long_ago).set_created(long_ago)).unwrap();
        }
        #[cfg(not(windows))]
        f.set_modified(long_ago).unwrap();
        drop(f);
        // Being copied right now: an old modification time (taken from its source), but new.
        let copying = d.join(".ohf-00000000beef.part");
        std::fs::write(&copying, "x").unwrap();
        std::fs::File::options().write(true).open(&copying).unwrap().set_modified(long_ago).unwrap();
        let expected_fresh = if cfg!(windows) { 1 } else { 0 };
        assert_eq!(sweep(&d, 2), 2 - expected_fresh);
        assert!(!old.exists() && fresh.exists() && other.exists());
        assert_eq!(copying.exists(), cfg!(windows));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn copies_of_read_only_files_are_published() {
        let d = temp_dir("readonly");
        let src = d.join("quelle.pdf");
        std::fs::write(&src, "%PDF-1.7").unwrap();
        let mut p = std::fs::metadata(&src).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&src, p).unwrap();
        let out = d.join("aus");
        std::fs::create_dir_all(&out).unwrap();
        let c = write_unique(&out, "copy", "pdf", |p| copy_contents(&src, p)).unwrap();
        assert_eq!(std::fs::read_to_string(&c).unwrap(), "%PDF-1.7");
        assert!(leftovers(&out).is_empty());
        let plain = out.join("inhalt.pdf");
        copy_contents(&src, &plain).unwrap();
        assert!(!std::fs::metadata(&plain).unwrap().permissions().readonly(), "only the content is copied");
        for f in [&src, &c] {
            let mut p = std::fs::metadata(f).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            let _ = std::fs::set_permissions(f, p);
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
