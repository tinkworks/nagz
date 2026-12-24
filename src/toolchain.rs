//! Which clippy nagz matches, and whether the linted workspace pins an older one in its `rust-toolchain.toml` or
//! `rust-toolchain`: lints that changed in between can give findings that its own `cargo clippy` doesn't.

use std::path::Path;

/// The release of clippy whose findings nagz gives: the channel of this repository's `rust-toolchain.toml` (a test checks).
pub const CLIPPY: &str = "1.100.1";

/// `1.N.P` as `(1, N, Some(P))` and `1.N` as `(1, N, None)`; nothing else (`stable`, `nightly-2026-01-01`,
/// `1.99.1-x86_64-unknown-linux-gnu`).
fn release(text: &str) -> Option<(u32, u32, Option<u32>)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().map(str::parse).transpose().ok()?;
    (parts.next().is_none() && !text.starts_with('+')).then_some((major, minor, patch))
}

/// The channel a toolchain file names: the whole one-line file, or the `channel` of its `[toolchain]` table.
fn channel(text: &str) -> Option<String> {
    let text = text.trim();
    if text.contains('\n') || text.contains('=') || text.starts_with('[') {
        let table = crate::manifest::toml(text).ok()?;
        return table.get("toolchain")?.get("channel")?.as_str().map(|c| c.trim().to_string());
    }
    Some(text.to_string())
}

/// Whether the release `pinned` is older than `ours`. Rustup takes `1.N` as the newest patch of 1.N, so without a patch only
/// the major and the minor count.
fn older(pinned: (u32, u32, Option<u32>), ours: (u32, u32, Option<u32>)) -> bool {
    let (major, minor, patch) = pinned;
    (major, minor) < (ours.0, ours.1) || ((major, minor) == (ours.0, ours.1) && patch.is_some_and(|patch| Some(patch) < ours.2))
}

/// The warning to print when the toolchain file's `text` (of `root`) pins a release older than [`CLIPPY`]. A pin that is no
/// release says nothing.
fn warning(root: &Path, text: &str) -> Option<String> {
    let pinned = channel(text)?;
    older(release(&pinned)?, release(CLIPPY)?).then(|| {
        format!(
            "warning: the toolchain of {} is {pinned}, and nagz matches clippy {CLIPPY}: the findings of a lint that changed in between can differ from those of `cargo clippy` there",
            root.display()
        )
    })
}

/// [`warning`] for the toolchain file at the `root`; none, or one that can't be read, says nothing. Rustup reads
/// `rust-toolchain` before `rust-toolchain.toml`.
#[must_use]
pub fn older_pin(root: &Path) -> Option<String> {
    let text = ["rust-toolchain", "rust-toolchain.toml"].iter().find_map(|name| std::fs::read_to_string(root.join(name)).ok())?;
    warning(root, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clippy_is_the_channel_of_this_repository() {
        let text = include_str!("../rust-toolchain.toml");
        assert_eq!(channel(text).as_deref(), Some(CLIPPY));
    }

    #[test]
    fn only_a_release_is_one() {
        assert_eq!(release("1.99.1"), Some((1, 99, Some(1))));
        assert_eq!(release("1.99"), Some((1, 99, None)));
        for no in ["stable", "beta", "nightly-2026-01-01", "1.99.1-x86_64-unknown-linux-gnu", "1.99.1.2", "1", "", "1.x"] {
            assert_eq!(release(no), None, "{no}");
        }
    }

    #[test]
    fn a_channel_is_a_line_or_a_table() {
        assert_eq!(channel("1.99.1\n").as_deref(), Some("1.99.1"));
        assert_eq!(channel("[toolchain]\nchannel = \"1.99\"\ncomponents = [\"clippy\"]\n").as_deref(), Some("1.99"));
        assert_eq!(channel("[toolchain]\ncomponents = [\"clippy\"]\n"), None);
        assert_eq!(channel("[toolchain\n"), None);
    }

    #[test]
    fn older_is_when_below_what_nagz_matches() {
        let at = |text: &str| warning(Path::new("w"), text);
        assert!(at("1.99.1\n").is_some_and(|w| w.contains("w is 1.99.1") && w.contains(CLIPPY)));
        assert!(at("1.99\n").is_some());
        assert!(at("[toolchain]\nchannel = \"1.99.1\"\n").is_some());
        assert!(at(&format!("{CLIPPY}\n")).is_none());
        assert!(at("1.101.0\n").is_none());
        assert!(at("1.101\n").is_none());
        assert!(at("stable\n").is_none());
        assert!(at("nightly-2026-01-01\n").is_none());
    }

    /// Rustup installs the newest patch of a `1.N`: `1.100` is 1.100.1, the clippy nagz matches. `1.100.0` is that patch.
    #[test]
    fn a_pin_without_a_patch_is_its_newest() {
        let at = |text: &str| warning(Path::new("w"), text);
        assert_eq!(CLIPPY, "1.100.1", "a new minor moves this test's pins too");
        assert!(at("1.100\n").is_none());
        assert!(at("[toolchain]\nchannel = \"1.100\"\n").is_none());
        assert!(at("1.100.0\n").is_some());
        assert!(at("1.99\n").is_some());
        assert!(at("0.101\n").is_some());
    }
}
