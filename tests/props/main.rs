//! Property tests (tear): generated crates, against real clippy and without it. See the README's "Property tests".
//!
//! On a pull request they run at a fixed seed and few cases. `NAGZ_PROPS=weekly` runs many cases at a random seed:
//!
//! ```bash
//! NAGZ_PROPS=weekly cargo nextest run --test props --profile ci
//! ```
//!
//! A failure prints the shrunk crate and a `PBT_REPLAY=tpbt2_...` line that replays it.

/// A property at this run's size and seed: `pr` cases at seed `fixed` on a pull request, `weekly` at a random seed in the
/// weekly run. It may take as long as it likes: a case here runs a compiler.
macro_rules! tuned {
    ($property:expr, $pr:expr, $weekly:expr, $fixed:expr $(,)?) => {{
        let p = $property
            .runs(crate::runs($pr, $weekly))
            .failure_dir(crate::failure_dir())
            .slow_case_ms(None)
            .total_generation_timeout_ms(None);
        match crate::seed($fixed) {
            Some(s) => p.seed(s),
            None => p,
        }
    }};
}

mod configured;
mod model;
mod no_clippy;
mod snippets;
mod targets;
mod vs_clippy;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Whether this is the weekly run: many cases, a random seed.
pub(crate) fn weekly() -> bool {
    std::env::var("NAGZ_PROPS").is_ok_and(|v| v == "weekly")
}

/// The cases of a property: `pr` on a pull request, `weekly` in the weekly run (`PBT_MAX_RUNS` overrides both).
pub(crate) fn runs(pr: usize, weekly_runs: usize) -> usize {
    if weekly() { weekly_runs } else { pr }
}

/// The seed of a pull request's run, `None` (a random one) in the weekly run. `PBT_SEED` overrides it.
pub(crate) fn seed(fixed: u64) -> Option<u64> {
    (!weekly()).then_some(fixed)
}

/// Where tear keeps the failures it saves, so that a test writes only under `CARGO_TARGET_TMPDIR`.
pub(crate) fn failure_dir() -> String {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join("tear-failures").to_string_lossy().into_owned()
}

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
pub(crate) struct Scratch(pub PathBuf);

impl Scratch {
    pub(crate) fn new(what: &str) -> Scratch {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-props-{what}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&path).expect("a directory under CARGO_TARGET_TMPDIR");
        Scratch(path)
    }

    /// Write `files` (paths from the root) under this directory.
    pub(crate) fn write(&self, files: &std::collections::BTreeMap<String, String>) {
        for (rel, text) in files {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
            std::fs::write(path, text).expect("a file");
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
