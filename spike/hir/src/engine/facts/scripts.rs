//! What the build scripts read, by what they told cargo (`cargo::rerun-if-changed`, `rerun-if-env-changed`): it decides what they
//! write and which `cfg`s they set, and so it is part of an index's key. cargo keeps what a script printed; a load runs the
//! scripts, or has their last run where nothing that they said they read changed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::outline::{hash, parse, tokens};
use super::walk;
use ra_ap_syntax::AstNode;

/// Files and directories, by their path from the root if they are under it, and environment variables.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Inputs {
    pub files: BTreeSet<String>,
    pub variables: BTreeSet<String>,
}

/// How a key names them.
const FILE: &str = "what a build script reads: ";
const VARIABLE: &str = "variable for a build script: ";

impl Inputs {
    /// Adds what the script of the package in `dir` reads, from its `OUT_DIR`. A package that comes from a registry or from git
    /// is always as it was: only what it reads elsewhere counts. An error if what the script printed isn't there.
    pub fn of_script(&mut self, root: &Path, dir: &Path, local: bool, out: &Path) -> Result<(), String> {
        let beside = out.parent().unwrap_or(out);
        // cargo's layout by package, and the one before it.
        let printed = ["run/stdout", "output"].iter().find_map(|name| std::fs::read(beside.join(name)).ok());
        let printed = printed.ok_or_else(|| format!("what the build script of {} reads isn't known", dir.display()))?;
        let printed = String::from_utf8_lossy(&printed);
        let mut said = false;
        for line in printed.lines() {
            let Some(line) = line.strip_prefix("cargo::").or_else(|| line.strip_prefix("cargo:")) else { continue };
            if let Some(path) = line.strip_prefix("rerun-if-changed=") {
                said = true;
                let path = plain(&dir.join(path.trim_end()));
                if local || !path.starts_with(dir) {
                    self.files.insert(path.strip_prefix(root).unwrap_or(&path).display().to_string());
                }
            } else if let Some(name) = line.strip_prefix("rerun-if-env-changed=") {
                said = true;
                self.variables.insert(name.trim_end().to_owned());
            }
        }
        // For cargo it reads all of its package then.
        if !said && local && !reads_no_file(dir) {
            self.files.insert(dir.strip_prefix(root).unwrap_or(dir).display().to_string());
        }
        Ok(())
    }

    /// Those that a key has.
    pub fn of_key(key: &BTreeMap<String, String>) -> Inputs {
        let named = |prefix: &str| key.keys().filter_map(|k| k.strip_prefix(prefix)).map(str::to_owned).collect();
        Inputs { files: named(FILE), variables: named(VARIABLE) }
    }

    /// Takes all of them out of a key.
    pub fn take_from(key: &mut BTreeMap<String, String>) {
        key.retain(|k, _| !k.starts_with(FILE) && !k.starts_with(VARIABLE));
    }

    /// Puts what they are now into a key. A variable can be a secret: its value isn't kept.
    pub fn add_to(&self, key: &mut BTreeMap<String, String>, root: &Path) -> Result<(), String> {
        for file in &self.files {
            key.insert(format!("{FILE}{file}"), state(&root.join(file))?);
        }
        for name in &self.variables {
            let value = std::env::var_os(name).map_or_else(|| "none".to_owned(), |v| format!("{:x}", hash([v.as_encoded_bytes()])));
            key.insert(format!("{VARIABLE}{name}"), value);
        }
        Ok(())
    }
}

/// A path without `.` and `..`, by its text.
fn plain(path: &Path) -> PathBuf {
    use std::path::Component::{CurDir, ParentDir};
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            CurDir => {}
            ParentDir => _ = out.pop(),
            part => out.push(part),
        }
    }
    out
}

/// A fingerprint of a file, or of all that is in a directory. One that isn't there has one too.
fn state(path: &Path) -> Result<String, String> {
    let say = |e: std::io::Error| format!("{}: {e}", path.display());
    let all = match std::fs::metadata(path) {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Ok("none".to_owned()),
        Err(e) => return Err(say(e)),
        Ok(is) if is.is_dir() => {
            let (texts, others) = walk(path)?;
            let mut parts: Vec<Vec<u8>> = texts.into_iter().flat_map(|(name, text)| [name.into_bytes(), text.into_bytes()]).collect();
            for name in others {
                let at = path.join(&name);
                // A link that leads nowhere, or to a directory, is there by its name alone.
                let bytes = if at.is_file() { std::fs::read(&at).map_err(say)? } else { Vec::new() };
                parts.extend([name.into_bytes(), bytes]);
            }
            hash(parts)
        }
        Ok(_) => hash([std::fs::read(path).map_err(say)?]),
    };
    Ok(format!("{all:x}"))
}

/// Whether a package's `build.rs` can't have read a file: it names nothing that could, and no other crate. Many scripts only pass
/// an argument to the linker, by the target, and say nothing to cargo.
fn reads_no_file(dir: &Path) -> bool {
    const READ: [&str; 22] = [
        "Command",
        "File",
        "OpenOptions",
        "canonicalize",
        "exists",
        "extern",
        "fs",
        "include",
        "include_bytes",
        "include_str",
        "is_dir",
        "is_file",
        "is_symlink",
        "metadata",
        "mod",
        "net",
        "process",
        "read_dir",
        "read_link",
        "symlink_metadata",
        "try_exists",
        "unsafe",
    ];
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
    let Some((script, manifest)) = read("build.rs").zip(read("Cargo.toml")) else { return false };
    let words = |t: ra_ap_syntax::SyntaxToken| READ.contains(&t.text().trim_start_matches("r#"));
    !manifest.contains("build-dependencies") && !tokens(parse(&script).syntax()).any(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a script that printed this reads, in the package `/w/p` of the workspace `/w`.
    fn read(name: &str, printed: &str, local: bool) -> (Vec<String>, Vec<String>) {
        let at = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/scripts-tests").join(name);
        std::fs::create_dir_all(at.join("run")).expect("a directory");
        std::fs::write(at.join("run/stdout"), printed).expect("a file");
        let mut inputs = Inputs::default();
        inputs.of_script(Path::new("/w"), Path::new("/w/p"), local, &at.join("out")).expect("it is there");
        (inputs.files.into_iter().collect(), inputs.variables.into_iter().collect())
    }

    #[test]
    fn a_script_says_what_it_reads() {
        let said = "cargo:rerun-if-changed=a.txt\ncargo::rerun-if-changed=../b\ncargo:rerun-if-env-changed=X\ncargo:rustc-cfg=y\n\
                    cargo:rerun-if-changed=../../c\nrerun-if-changed=no\n";
        let named = |n: &[&str]| n.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(read("local", said, true), (named(&["/c", "b", "p/a.txt"]), named(&["X"])));
        assert_eq!(read("other", said, false), (named(&["/c", "b"]), named(&["X"])));
        assert_eq!(read("silent", "cargo:rustc-cfg=y\n", true), (named(&["p"]), vec![]));
        assert_eq!(read("silent-other", "", false), (vec![], vec![]));
    }

    /// Each name that asks the file system something, in a script that says nothing to cargo.
    #[test]
    fn a_silent_script_that_can_read_a_file_is_not_let_off() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/scripts-tests/reads-no-file");
        std::fs::create_dir_all(&dir).expect("a directory");
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"p\"\n").expect("a file");
        let lets_off = |body: &str| {
            std::fs::write(dir.join("build.rs"), format!("fn main() {{ {body} }}\n")).expect("a file");
            reads_no_file(&dir)
        };
        assert!(lets_off("println!(\"cargo::rustc-link-arg=-s\");"));
        for name in ["exists", "try_exists", "metadata", "symlink_metadata", "read_link", "is_symlink", "is_file", "is_dir", "read_dir"] {
            assert!(!lets_off(&format!("_ = std::path::Path::new(\"a\").{name}();")), "{name}");
        }
    }

    #[test]
    fn what_a_script_printed_must_be_there() {
        let mut inputs = Inputs::default();
        let said = inputs.of_script(Path::new("/w"), Path::new("/w/p"), true, Path::new("/nowhere/out"));
        assert!(said.is_err_and(|e| e.contains("/w/p")));
    }
}
