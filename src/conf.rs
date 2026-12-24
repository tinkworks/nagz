//! Which `.clippy.toml` or `clippy.toml` clippy 1.100.1 reads for a package: the nearest one from the package's directory
//! up to the top of the file system, past the root of the tree and of the repository; from `CLIPPY_CONF_DIR` when that is
//! set, and the package's directory plays no part then.
//!
//! In the tree, [`Files::has`] says what is there. Outside of it, [`Files::clippy_toml_outside`] does, which a tree in
//! memory answers with nothing.

use crate::files::Files;
use crate::needed::may_have_member;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The names of the file, in the order in which clippy takes them.
const NAMES: [&str; 2] = [".clippy.toml", "clippy.toml"];

/// The variable that names the directory in which clippy starts to look.
pub const CONF_DIR: &str = "CLIPPY_CONF_DIR";

/// A clippy configuration that is outside of a tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outside {
    pub path: PathBuf,
    /// `None` when it can't be read as UTF-8 text.
    pub text: Option<String>,
    /// The `clippy.toml` beside it that clippy leaves unread.
    pub other: Option<PathBuf>,
}

/// Where a package's configuration is.
pub(crate) struct Place {
    pub(crate) path: PathBuf,
    pub(crate) other: Option<PathBuf>,
}

/// The first of `dirs` with a configuration that `there` knows.
fn nearest<'a>(dirs: impl Iterator<Item = &'a Path>, there: impl Fn(&Path) -> bool) -> Option<Place> {
    dirs.map(|dir| NAMES.map(|name| dir.join(name))).find_map(|[first, second]| match (there(&first), there(&second)) {
        (true, two) => Some(Place { path: first, other: two.then_some(second) }),
        (false, true) => Some(Place { path: second, other: None }),
        (false, false) => None,
    })
}

/// The configuration that `files` has in `from`, a directory of the tree, or above it up to the root.
pub(crate) fn in_tree(files: &dyn Files, from: &Path) -> Option<Place> {
    nearest(from.ancestors().take_while(|dir| dir.starts_with(files.root())), |path| files.has(path))
}

/// The directories from `from` to the top of the file system, and the files in them that may be a configuration.
pub(crate) fn candidates(from: &Path) -> impl Iterator<Item = PathBuf> {
    from.ancestors().flat_map(|dir| NAMES.map(|name| dir.join(name)))
}

/// Whether the disk has the file `path`, by a link too. As clippy does, one that can't be looked at is passed over.
pub(crate) fn on_disk(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|found| !found.is_dir())
}

/// The text of the file `path` on the disk.
pub(crate) fn disk_text(path: &Path) -> Option<String> {
    String::from_utf8(std::fs::read(path).ok()?).ok()
}

/// The configuration in `from` or above it, as `there` and `text` have the files.
pub(crate) fn outside(from: &Path, there: impl Fn(&Path) -> bool, text: impl Fn(&Path) -> Option<String>) -> Option<Outside> {
    let Place { path, other } = nearest(from.ancestors(), there)?;
    Some(Outside { text: text(&path), path, other })
}

/// Where cargo looks for its configuration in a directory.
pub(crate) const CARGO: [&str; 2] = [".cargo/config.toml", ".cargo/config"];

/// The text of each cargo configuration on the disk above the directory `root`; `None` for one that can't be read.
pub(crate) fn cargo_above(root: &Path) -> Vec<Option<String>> {
    let Ok(root) = std::fs::canonicalize(root) else { return Vec::new() };
    let places = root.ancestors().skip(1).flat_map(|dir| CARGO.map(|name| dir.join(name)));
    places.filter(|path| on_disk(path)).map(|path| disk_text(&path)).collect()
}

/// Whether the nearest manifest on the disk above the directory `root` that has a `[workspace]` may have a package there for a member.
/// One that can't be read may.
pub(crate) fn workspace_above(root: &Path) -> bool {
    let Ok(root) = std::fs::canonicalize(root) else { return false };
    let above = root.ancestors().skip(1).filter(|dir| on_disk(&dir.join("Cargo.toml")));
    let mut said = above.filter_map(|dir| match disk_text(&dir.join("Cargo.toml")).and_then(|text| text.parse::<toml::Table>().ok()) {
        Some(doc) => doc.contains_key("workspace").then(|| may_have_member(&doc, dir, &root)),
        None => Some(true),
    });
    said.next().unwrap_or(false)
}

/// Where clippy starts to look when `CLIPPY_CONF_DIR` is `value`, for [`Config::conf_dir`](crate::Config::conf_dir): from
/// the root when it is in the tree at `root`, absolute otherwise. A relative value is one from the workspace's root, where
/// cargo runs clippy.
///
/// # Errors
/// When there is nothing at `value`, or it is empty: clippy fails on every crate then.
pub fn conf_dir(root: &Path, value: &OsStr) -> Result<PathBuf, String> {
    let wrong = |why: &str| format!("{CONF_DIR}={}: clippy can't read it as a directory: {why}", value.to_string_lossy());
    if value.is_empty() {
        return Err(wrong("it is empty"));
    }
    let real = |path: &Path| std::fs::canonicalize(path).map_err(|e| wrong(&e.to_string()));
    let (root, dir) = (real(root)?, real(&root.join(value))?);
    Ok(dir.strip_prefix(&root).map(Path::to_path_buf).unwrap_or(dir))
}
