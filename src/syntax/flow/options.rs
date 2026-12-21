//! What the lints of control flow and matches read besides the syntax: the edition and the MSRV of the package, and the
//! options of `clippy.toml` that are theirs.

use ra_ap_syntax::SyntaxNode;
use toml::{Table, Value};

/// A Rust version, as `(major, minor, patch)`.
pub(crate) type Version = (u64, u64, u64);

/// The first version with let chains, which `collapsible_if` needs to join an `if let`.
pub(crate) const LET_CHAINS: Version = (1, 88, 0);
/// `Waker::noop`, which `manual_noop_waker` suggests.
pub(crate) const WAKER_NOOP: Version = (1, 85, 0);
/// `mem::take`.
pub(crate) const MEM_TAKE: Version = (1, 40, 0);
/// `bool::then_some`.
pub(crate) const BOOL_THEN_SOME: Version = (1, 62, 0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Flow {
    /// The package's edition, a year. A file with no package is read as the newest.
    pub(crate) edition: u16,
    /// `msrv` in clippy.toml, or else `rust-version` in Cargo.toml: no lint that needs a newer Rust fires. A
    /// `#[clippy::msrv]` above the code sets its own.
    pub(crate) msrv: Option<Version>,
    /// `excessive-nesting-threshold` in clippy.toml: 0 is off.
    pub(crate) nesting_threshold: u64,
    /// `lint-commented-code` in clippy.toml: `collapsible_if` joins `if`s that have a comment between them, and
    /// `collapsible_else_if` takes an `else` block that has a comment (the one field for it).
    pub(crate) commented_code: bool,
}

impl Default for Flow {
    fn default() -> Flow {
        Flow { edition: 2024, msrv: None, nesting_threshold: 0, commented_code: false }
    }
}

/// `1.70`, `1.70.0` or `1.70.0-nightly`: what rustc's `parse_version` takes of a version.
pub(crate) fn version(text: &str) -> Option<Version> {
    let mut parts = text.trim().split('-').next()?.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    parts.next().is_none().then_some((major, minor, patch))
}

impl Flow {
    /// The options of a `clippy.toml` that [`crate::manifest::clippy_toml`] took: it refuses a value of the wrong type.
    pub(crate) fn take_clippy_toml(&mut self, doc: &Table) {
        let count = doc.get("excessive-nesting-threshold").and_then(Value::as_integer);
        self.nesting_threshold = count.and_then(|n| u64::try_from(n).ok()).unwrap_or(self.nesting_threshold);
        self.commented_code = doc.get("lint-commented-code").and_then(Value::as_bool).unwrap_or(self.commented_code);
        if let Some(v) = doc.get("msrv").and_then(Value::as_str).and_then(version) {
            self.msrv = Some(v);
        }
    }

    /// What a package's `Cargo.toml` says: `edition` and `rust-version`, each of which may be the workspace's. Without
    /// an `msrv` in clippy.toml, whose options come after this, cargo's `rust-version` is the MSRV.
    pub(crate) fn apply_package(&mut self, manifest: &Table, workspace: Option<&Table>) {
        let package = manifest.get("package").and_then(Value::as_table);
        let inherited = |key: &str| {
            let own = package?.get(key)?;
            if own.get("workspace").and_then(Value::as_bool) == Some(true) {
                workspace?.get("workspace")?.get("package")?.get(key)
            } else {
                Some(own)
            }
        };
        // Cargo reads a package with no edition as 2015.
        self.edition = match package {
            Some(_) => inherited("edition").and_then(Value::as_str).and_then(|e| e.parse().ok()).unwrap_or(2015),
            None => self.edition,
        };
        if let Some(v) = inherited("rust-version").and_then(Value::as_str).and_then(version) {
            self.msrv = Some(v);
        }
    }
}

/// The MSRV at `node`: the nearest `#[clippy::msrv = ".."]` on it or what is around it, or else the package's.
pub(crate) fn msrv_at(node: &SyntaxNode, base: Option<Version>) -> Option<Version> {
    let attrs = |n: SyntaxNode| crate::source::own_attrs(&n).collect::<Vec<_>>();
    for around in node.ancestors() {
        if let Some(v) = attrs(around).iter().find_map(|a| a.strip_prefix("clippy::msrv=")).and_then(|v| version(v.trim_matches('"'))) {
            return Some(v);
        }
    }
    base
}

/// Does an MSRV of `have` meet `need`? Without one, everything does.
pub(crate) fn meets(have: Option<Version>, need: Version) -> bool {
    have.is_none_or(|h| h >= need)
}
