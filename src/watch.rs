//! Tells whether something changed in a folder, as reported by the operating system.
//! The service asks once a second; nothing waits and no thread is needed.
//!
//! This only decides *when* a folder is looked at. What is in it, and whether a file is
//! complete, is always decided by looking (`sources::scan`): network shares and some
//! container mounts report nothing, so the folder is also looked at every now and then.

use std::path::Path;

pub struct Folder(imp::Folder);

impl Folder {
    /// `None` if the system cannot watch this folder.
    pub fn open(path: &Path, subfolders: bool) -> Option<Folder> {
        imp::Folder::open(path, subfolders).map(Folder)
    }

    /// Whether anything changed since the last call. `None`: no longer watched (the folder
    /// was removed or replaced), open it again.
    pub fn changed(&mut self) -> Option<bool> {
        self.0.changed()
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    pub struct Folder {
        fd: OwnedFd,
        root: PathBuf,
        root_watch: i32,
        subfolders: bool,
    }

    const EVENTS: u32 = libc::IN_CREATE
        | libc::IN_MOVED_TO
        | libc::IN_CLOSE_WRITE
        | libc::IN_MODIFY
        | libc::IN_ATTRIB
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;

    impl Folder {
        pub fn open(root: &Path, subfolders: bool) -> Option<Folder> {
            // SAFETY: a plain call; the descriptor it returns is owned by nobody else.
            let fd = unsafe {
                let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
                if fd < 0 {
                    return None;
                }
                OwnedFd::from_raw_fd(fd)
            };
            let mut f = Folder { fd, root: root.to_path_buf(), root_watch: -1, subfolders };
            f.root_watch = f.add(root)?;
            f.add_subfolders().then_some(f)
        }

        fn add(&self, dir: &Path) -> Option<i32> {
            let name = CString::new(dir.as_os_str().as_bytes()).ok()?;
            // SAFETY: valid descriptor and zero-terminated name.
            let w = unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), name.as_ptr(), EVENTS | libc::IN_ONLYDIR) };
            (w >= 0).then_some(w)
        }

        /// Adding a folder twice is harmless. False: more folders than the system watches.
        fn add_subfolders(&self) -> bool {
            if !self.subfolders {
                return true;
            }
            walkdir::WalkDir::new(&self.root)
                .min_depth(1)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_dir())
                .all(|e| self.add(e.path()).is_some() || std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOSPC))
        }

        pub fn changed(&mut self) -> Option<bool> {
            const HEAD: usize = std::mem::size_of::<libc::inotify_event>();
            let mut buf = [0u8; 16 * 1024];
            let (mut any, mut new_folder) = (false, false);
            loop {
                // SAFETY: reads at most the size of the buffer.
                let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    break;
                }
                any = true;
                let mut at = 0;
                while at + HEAD <= n as usize {
                    // SAFETY: the kernel writes whole events; read unaligned from the buffer.
                    let e: libc::inotify_event = unsafe { std::ptr::read_unaligned(buf[at..].as_ptr().cast()) };
                    let gone = libc::IN_IGNORED | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_UNMOUNT;
                    if e.wd == self.root_watch && e.mask & gone != 0 {
                        return None;
                    }
                    new_folder |= e.mask & (libc::IN_ISDIR | libc::IN_Q_OVERFLOW) != 0;
                    at += HEAD + e.len as usize;
                }
            }
            if new_folder && !self.add_subfolders() {
                return None;
            }
            Some(any)
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    pub struct Folder(isize);

    #[link(name = "kernel32")]
    extern "system" {
        fn FindFirstChangeNotificationW(path: *const u16, subtree: i32, filter: u32) -> isize;
        fn FindNextChangeNotification(handle: isize) -> i32;
        fn FindCloseChangeNotification(handle: isize) -> i32;
        fn WaitForSingleObject(handle: isize, millis: u32) -> u32;
    }

    impl Folder {
        pub fn open(root: &Path, subfolders: bool) -> Option<Folder> {
            const NAMES_SIZE_AND_TIME: u32 = 0x1 | 0x2 | 0x8 | 0x10;
            let name: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: zero-terminated name; -1 means failure.
            let h = unsafe { FindFirstChangeNotificationW(name.as_ptr(), subfolders as i32, NAMES_SIZE_AND_TIME) };
            (h != -1 && h != 0).then_some(Folder(h))
        }

        pub fn changed(&mut self) -> Option<bool> {
            // SAFETY: the handle is valid until `drop`.
            unsafe {
                match WaitForSingleObject(self.0, 0) {
                    0 => (FindNextChangeNotification(self.0) != 0).then_some(true),
                    258 => Some(false), // WAIT_TIMEOUT
                    _ => None,
                }
            }
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            // SAFETY: closed once.
            unsafe { FindCloseChangeNotification(self.0) };
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    pub struct Folder;

    impl Folder {
        pub fn open(_: &std::path::Path, _: bool) -> Option<Folder> {
            None
        }

        pub fn changed(&mut self) -> Option<bool> {
            None
        }
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn seen(f: &mut Folder) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(5) {
            if f.changed().unwrap() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn new_files_are_reported_also_in_new_subfolders() {
        let d = std::env::temp_dir().join(format!("ocr-hotfolder-test-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut f = Folder::open(&d, true).unwrap();
        assert_eq!(f.changed(), Some(false));
        std::fs::write(d.join("a.pdf"), "x").unwrap();
        assert!(seen(&mut f));
        std::fs::create_dir(d.join("sub")).unwrap();
        assert!(seen(&mut f));
        // Let the events of the folder itself pass, then write into it.
        std::thread::sleep(Duration::from_millis(200));
        while f.changed().unwrap() {}
        std::fs::write(d.join("sub").join("b.pdf"), "x").unwrap();
        assert!(seen(&mut f));
        drop(f);
        let _ = std::fs::remove_dir_all(&d);
        assert!(Folder::open(&d, false).is_none(), "no such folder");
    }
}
