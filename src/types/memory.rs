//! The most memory that a run with `--types` may take (`--max-memory`), and how much this process has.
//!
//! A machine that runs out kills some process, on a CI runner often the one that would have said why. So the limit is looked at
//! between the pieces of work, and a run that is over it ends with an error and no findings, as one whose workspace can't be loaded.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const MIB: u64 = 1 << 20;

/// What a run may use of the machine.
#[derive(Clone, Copy, Debug)]
pub struct Resources {
    pub threads: usize,
    /// The most bytes of memory that nagz itself may have resident. Cargo's processes and the proc macro server aren't counted.
    pub max_memory: Option<u64>,
}

/// The limit of a run, which its threads share.
pub(super) struct Limit {
    max: Option<u64>,
    /// Why there is no more room. It stays so: a thread that stopped for it left work undone.
    stopped: OnceLock<String>,
    /// When it was last looked at.
    last: Mutex<Option<Instant>>,
    resident: fn() -> Option<u64>,
}

impl Limit {
    /// Asking the system costs from some microseconds (Linux) to some milliseconds (macOS), and there are many small bodies.
    const EVERY: Duration = Duration::from_millis(50);

    pub(super) fn new(max: Option<u64>) -> Limit {
        Limit { max, stopped: OnceLock::new(), last: Mutex::new(None), resident }
    }

    /// Whether there is room for more work: looked up when that is due, else as it was.
    pub(super) fn has_room(&self) -> Result<(), String> {
        let is_due = || {
            // Another thread that has the lock is looking.
            let Ok(mut last) = self.last.try_lock() else { return false };
            let is_due = last.is_none_or(|last| last.elapsed() >= Limit::EVERY);
            if is_due {
                *last = Some(Instant::now());
            }
            is_due
        };
        if self.max.is_some() && is_due() { self.look() } else { self.said() }
    }

    /// The same, looked up now.
    pub(super) fn look(&self) -> Result<(), String> {
        let Some(max) = self.max else { return Ok(()) };
        let why = match (self.resident)() {
            None => Some("--max-memory: this system doesn't say how much memory nagz has".to_owned()),
            Some(now) if now > max => Some(format!(
                "stopped at {} MiB of memory, over the {} MiB of --max-memory, so nothing was checked",
                now.div_ceil(MIB),
                max / MIB
            )),
            Some(_) => None,
        };
        if let Some(why) = why {
            self.stopped.get_or_init(|| why);
        }
        self.said()
    }

    fn said(&self) -> Result<(), String> {
        self.stopped.get().map_or(Ok(()), |why| Err(why.clone()))
    }
}

/// How many bytes of memory this process has resident.
#[cfg(target_os = "linux")]
fn resident() -> Option<u64> {
    status("VmRSS:")
}

#[cfg(not(target_os = "linux"))]
fn resident() -> Option<u64> {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok()?;
    std::str::from_utf8(&out.stdout).ok()?.trim().parse::<u64>().ok()?.checked_mul(1024)
}

/// The most bytes that it had, where the system says.
pub(super) fn peak() -> Option<u64> {
    status("VmHWM:")
}

/// A line of Linux's `/proc/self/status`, which counts in kB.
fn status(line: &str) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb = text.lines().find_map(|l| l.strip_prefix(line))?.trim().strip_suffix("kB")?.trim();
    kb.parse::<u64>().ok()?.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(resident: fn() -> Option<u64>, max: Option<u64>) -> Limit {
        Limit { resident, ..Limit::new(max) }
    }

    #[test]
    fn without_a_limit_nothing_is_asked() {
        let limit = at(|| panic!("asked"), None);
        assert_eq!((limit.has_room(), limit.look()), (Ok(()), Ok(())));
    }

    #[test]
    fn over_the_limit_every_later_look_says_so() {
        let limit = at(|| Some(3 * MIB + 1), Some(3 * MIB));
        let why = limit.has_room().expect_err("over");
        assert_eq!(why, "stopped at 4 MiB of memory, over the 3 MiB of --max-memory, so nothing was checked");
        // Not due yet, and said all the same.
        assert_eq!(limit.has_room(), Err(why));
        assert_eq!(at(|| Some(3 * MIB), Some(3 * MIB)).has_room(), Ok(()));
    }

    /// The first look has no answer or one over the limit and the next would be fine: the work that was left out stays left out.
    #[test]
    fn what_stopped_a_thread_is_said_at_the_end_too() {
        let mut limit = at(|| None, Some(MIB));
        let why = limit.has_room().expect_err("no answer");
        limit.resident = || Some(0);
        assert_eq!(limit.look(), Err(why));
        let mut limit = at(|| Some(2 * MIB), Some(MIB));
        assert!(limit.has_room().is_err());
        limit.resident = || Some(0);
        assert!(limit.look().is_err());
    }

    #[test]
    fn this_system_says_what_this_process_has() {
        assert!(resident().is_some_and(|bytes| bytes > MIB));
    }
}
