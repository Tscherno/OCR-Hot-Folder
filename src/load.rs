//! Keeps the service from taking over the computer: few recognition threads, low priority,
//! and no recognition while memory is short.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MIB: u64 = 1 << 20;
/// Most recognition threads unless a number is set in the options.
const AUTO_THREADS: usize = 4;
/// What recognising a page needs at most (text detection in strips, page images, output).
const PAGE_NEED: u64 = 1900 * MIB;
/// Stays free for other programs.
const RESERVE: u64 = 1024 * MIB;

/// Recognition threads: the setting, or with 0 at most four.
pub fn threads(setting: usize) -> usize {
    if setting > 0 {
        return setting;
    }
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, AUTO_THREADS)
}

/// Other programs come first. Call before any thread is started (Linux: threads inherit it).
pub fn lower_priority() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn SetPriorityClass(process: isize, class: u32) -> i32;
        }
        const BELOW_NORMAL: u32 = 0x4000;
        // SAFETY: plain calls on the pseudo handle of this process.
        if unsafe { SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL) } == 0 {
            eprintln!("The low priority could not be set.");
        }
    }
    #[cfg(unix)]
    {
        extern "C" {
            fn nice(inc: i32) -> i32;
        }
        // SAFETY: only changes the scheduling priority of this process.
        unsafe { nice(10) };
    }
}

/// Total and available memory: the computer's or the container's, whichever is tighter.
#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub total: u64,
    pub free: u64,
}

#[cfg(windows)]
pub fn memory() -> Option<Memory> {
    #[repr(C)]
    #[derive(Default)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }
    let mut m = MemoryStatusEx { length: std::mem::size_of::<MemoryStatusEx>() as u32, ..Default::default() };
    // SAFETY: the structure has the layout and size the function expects.
    let ok = unsafe { GlobalMemoryStatusEx(&mut m) } != 0;
    (ok && m.total_phys > 0).then(|| Memory { total: m.total_phys, free: m.avail_phys.min(m.avail_page_file) })
}

#[cfg(not(windows))]
pub fn memory() -> Option<Memory> {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    let field = |text: &str, name: &str| {
        text.lines().find_map(|l| l.strip_prefix(name)?.trim_start_matches(':').split_whitespace().next()?.parse::<u64>().ok())
    };
    let info = read("/proc/meminfo")?;
    let mut m = Memory { total: field(&info, "MemTotal")? * 1024, free: field(&info, "MemAvailable")? * 1024 };
    // cgroup v2, then v1. "max" (no limit) does not parse and counts as none.
    for (limit, used, stat, cache) in [
        ("/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory.current", "/sys/fs/cgroup/memory.stat", ["inactive_file", "active_file"]),
        (
            "/sys/fs/cgroup/memory/memory.limit_in_bytes",
            "/sys/fs/cgroup/memory/memory.usage_in_bytes",
            "/sys/fs/cgroup/memory/memory.stat",
            ["total_inactive_file", "total_active_file"],
        ),
    ] {
        let number = |p: &str| read(p).and_then(|v| v.trim().parse::<u64>().ok());
        if let (Some(limit), Some(used)) = (number(limit), number(used)) {
            // The file cache is given back when it is needed.
            let stat = read(stat).unwrap_or_default();
            let cache: u64 = cache.iter().filter_map(|name| field(&stat, name)).sum();
            m.total = m.total.min(limit);
            m.free = m.free.min(limit.saturating_sub(used.saturating_sub(cache)));
            break;
        }
    }
    Some(m)
}

/// Whether a page may be recognised now. On small machines half of the memory is enough,
/// they would wait forever otherwise.
fn enough(m: Memory) -> bool {
    m.free >= (PAGE_NEED + RESERVE).min(m.total / 2)
}

/// Wait until enough memory is free; `waiting` is called once if that takes a while.
/// False when cancelled or when `limit` is over.
pub fn wait_for_memory(cancel: &AtomicBool, limit: Option<Duration>, mut waiting: impl FnMut()) -> bool {
    let start = Instant::now();
    let mut told = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        if memory().is_none_or(enough) {
            return true;
        }
        if limit.is_some_and(|l| start.elapsed() >= l) {
            return false;
        }
        if !told {
            told = true;
            waiting();
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_threads_leave_the_computer_usable() {
        assert!((1..=AUTO_THREADS).contains(&threads(0)));
        assert_eq!(threads(1), 1);
        assert_eq!(threads(24), 24, "a number chosen on purpose counts");
    }

    #[test]
    fn recognition_waits_for_memory() {
        const G: u64 = 1 << 30;
        assert!(!enough(Memory { total: 32 * G, free: 2 * G }));
        assert!(enough(Memory { total: 32 * G, free: 4 * G }));
        // Small machine or container: half of it.
        assert!(enough(Memory { total: 4 * G, free: 2 * G }));
        assert!(!enough(Memory { total: 4 * G, free: G }));
        let m = memory().expect("memory of this computer");
        assert!(m.free > 0 && m.free <= m.total);
        assert!(!wait_for_memory(&AtomicBool::new(true), None, || ()), "cancelled");
    }
}
