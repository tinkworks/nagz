//! Where cargo put the source of a package that the tree depends on and doesn't have, for `disallowed_methods`: in the
//! registry's `src` directory or a git checkout, both in cargo's own directory, as the root's `Cargo.lock` picks it.
//!
//! Nothing here runs cargo or asks the network: a package that cargo didn't unpack is one without a source.

use crate::builds::Features;
use crate::cfg::{ANY_NAME, unsure_of};
use crate::files::{Dir, Files};
use crate::manifest;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use toml::{Table, Value};

/// A `Cargo.lock`.
#[derive(Debug, Default)]
pub(crate) struct Lock {
    packages: Vec<Locked>,
    by_name: HashMap<String, Vec<usize>>,
}

#[derive(Debug, PartialEq, Eq)]
struct Locked {
    name: String,
    version: String,
    /// `None` for one that a path leads to: a member, or what a `path` or a `[patch]` names.
    source: Option<String>,
    /// Each as the lock has it: a name, with the version and the source where the name alone isn't clear.
    dependencies: Vec<String>,
}

impl Lock {
    pub(crate) fn of(text: &str) -> Lock {
        let doc = manifest::table(text);
        let mut out = Lock::default();
        for package in doc.get("package").and_then(Value::as_array).into_iter().flatten() {
            let text = |key: &str| package.get(key).and_then(Value::as_str).map(String::from);
            let (Some(name), Some(version)) = (text("name"), text("version")) else { continue };
            let dependencies = package.get("dependencies").and_then(Value::as_array).into_iter().flatten();
            let dependencies = dependencies.filter_map(Value::as_str).map(String::from).collect();
            out.by_name.entry(name.clone()).or_default().push(out.packages.len());
            out.packages.push(Locked { name, version, source: text("source"), dependencies });
        }
        out
    }

    /// The packages named `name` that a path leads to.
    pub(crate) fn by_path(&self, name: &str) -> Vec<usize> {
        let named = self.by_name.get(name).into_iter().flatten().copied();
        named.filter(|&i| self.is_by_path(i)).collect()
    }

    pub(crate) fn is_by_path(&self, package: usize) -> bool {
        self.packages[package].source.is_none()
    }

    /// The dependencies of `package` on one named `name`: several where the manifest renames them, or where the targets differ.
    pub(crate) fn dependencies(&self, package: usize, name: &str) -> Vec<usize> {
        let mut out = Vec::new();
        for given in &self.packages[package].dependencies {
            let mut parts = given.splitn(3, ' ');
            if parts.next() != Some(name) {
                continue;
            }
            let (version, source) = (parts.next(), parts.next().map(|s| s.trim_start_matches('(').trim_end_matches(')')));
            let is_it = |i: &usize| {
                let one = &self.packages[*i];
                // The lock leaves out what comes after a git source's `#`.
                let of_source = |s: &str| one.source.as_deref().is_some_and(|own| own.split('#').next() == s.split('#').next());
                version.is_none_or(|v| v == one.version) && source.is_none_or(of_source)
            };
            out.extend(self.by_name.get(name).into_iter().flatten().copied().filter(is_it));
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// What each package depends on from outside of the tree, by the name of the package that a path leads to: what a change to
    /// the lock may give another answer.
    pub(crate) fn by_member(&self) -> BTreeMap<&str, BTreeSet<(&str, &str, &str)>> {
        let mut out: BTreeMap<&str, BTreeSet<(&str, &str, &str)>> = BTreeMap::new();
        for (i, member) in self.packages.iter().enumerate().filter(|(_, p)| p.source.is_none()) {
            // What a library of another package hands on may be a third's: all that it leads to counts.
            let (mut todo, mut seen) = (vec![i], BTreeSet::from([i]));
            while let Some(at) = todo.pop() {
                let names = self.packages[at].dependencies.iter().filter_map(|d| d.split(' ').next());
                let next: Vec<usize> = names.flat_map(|name| self.dependencies(at, name)).collect();
                todo.extend(next.into_iter().filter(|&to| seen.insert(to)));
            }
            let outside = seen.iter().map(|&to| &self.packages[to]).filter_map(|p| Some((&*p.name, &*p.version, p.source.as_deref()?)));
            out.entry(&member.name).or_default().extend(outside);
        }
        out
    }
}

/// How much Rust one package outside of the tree may have, in bytes. More is taken for no source: the run would wait for it.
const MOST: u64 = 64 << 20;

/// The source of a package outside of the tree.
pub(crate) struct Source {
    /// The package's own directory, by a path that [`Source::files`] has.
    pub(crate) dir: PathBuf,
    /// The directory of the package, or of the checkout that it is in, and its files once something asks for them.
    top: PathBuf,
    files: OnceLock<Option<Dir>>,
    pub(crate) doc: Table,
    /// `[workspace.dependencies]` of the checkout.
    pub(crate) shared: Option<Value>,
    /// What is known of its features and names, which is nothing: `Cargo.lock` doesn't say which are on.
    pub(crate) on: Features,
}

impl Source {
    fn new(top: PathBuf, dir: PathBuf) -> Option<Source> {
        let read = |dir: &Path| std::fs::read_to_string(dir.join("Cargo.toml")).ok().map(|text| manifest::table(&text));
        let doc = read(&dir)?;
        let shared = if top == dir { None } else { read(&top) };
        let shared = shared.as_ref().and_then(|doc| doc.get("workspace")?.get("dependencies")).cloned();
        let mut on = Features::from([unsure_of("*")]);
        let script = doc.get("package").and_then(|p| p.get("build"));
        if script.is_some_and(|b| b.as_bool() != Some(false)) || (script.is_none() && dir.join("build.rs").is_file()) {
            on.insert(ANY_NAME.to_string());
        }
        Some(Source { dir, top, files: OnceLock::new(), doc, shared, on })
    }

    /// Its files, unless they are too large to be read ([`MOST`]).
    pub(crate) fn files(&self) -> Option<&Dir> {
        let listed = || {
            let files = Dir::new(&self.top);
            let of_package = files.paths().iter().filter(|p| p.starts_with(&self.dir));
            let size = of_package.filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum::<u64>();
            (size <= MOST).then_some(files)
        };
        self.files.get_or_init(listed).as_ref()
    }
}

/// The directories directly in `dir`, in the order of their names.
fn directories(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    out.sort();
    out
}

/// Which of the packages of `lock`, the text of a `Cargo.lock`, are in cargo's directory `home`: a sign for each, in their order. It reads no
/// file and doesn't parse the lock, as each run asks for it.
pub(crate) fn there(lock: &str, home: &Path) -> String {
    let registries = directories(&home.join("registry/src"));
    let checkouts: Vec<PathBuf> = directories(&home.join("git/checkouts")).iter().flat_map(|of| directories(of)).collect();
    let is_commit_s =
        |dir: &PathBuf, commit: &str| dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.len() >= 7 && commit.starts_with(n));
    let one = |package: &str| {
        let value = |key: &str| {
            let line = package.lines().find_map(|line| line.strip_prefix(key)?.trim_start().strip_prefix('='))?;
            Some(line.trim().trim_matches('"'))
        };
        let (name, version, source) = (value("name")?, value("version")?, value("source")?);
        let count = match source.strip_prefix("git+") {
            Some(at) => checkouts.iter().filter(|dir| at.rsplit_once('#').is_some_and(|(_, commit)| is_commit_s(dir, commit))).count(),
            None => registries.iter().filter(|registry| registry.join(format!("{name}-{version}")).is_dir()).count(),
        };
        Some(count.to_string())
    };
    lock.split("[[package]]").skip(1).map(|package| one(package).unwrap_or_else(|| "-".to_string())).collect()
}

/// The source of `package`, one of `lock`, in cargo's directory `home`.
pub(crate) fn source(lock: &Lock, package: usize, home: &Path) -> Option<Source> {
    let Locked { name, version, source, .. } = &lock.packages[package];
    let source = source.as_deref()?;
    // They name a directory below.
    if [name, version].iter().any(|part| part.is_empty() || part.contains(['/', '\\'])) {
        return None;
    }
    if let Some(at) = source.strip_prefix("git+") {
        let commit = at.rsplit_once('#')?.1;
        let is_it = |dir: &PathBuf| dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.len() >= 7 && commit.starts_with(n));
        let checkout = directories(&home.join("git/checkouts")).iter().flat_map(|of| directories(of)).find(is_it)?;
        let files = Dir::new(&checkout);
        let named = |path: &&PathBuf| {
            let doc = files.text(path).map_or_default(|text| manifest::table(&text));
            doc.get("package").and_then(|p| p.get("name")).and_then(Value::as_str) == Some(name)
        };
        let dir = files.paths().iter().filter(|p| p.ends_with("Cargo.toml")).find(named)?.parent()?.to_path_buf();
        return Source::new(files.root().to_path_buf(), dir);
    }
    // Two registries may have a package of one name and version: which directory is whose isn't written there.
    let unpacked = directories(&home.join("registry/src")).into_iter().map(|registry| registry.join(format!("{name}-{version}")));
    let mut unpacked = unpacked.filter(|dir| dir.join("Cargo.toml").is_file());
    let (first, other) = (unpacked.next()?, unpacked.next());
    if other.is_some() {
        return None;
    }
    let dir = std::fs::canonicalize(first).ok()?;
    Source::new(dir.clone(), dir)
}

#[cfg(test)]
mod tests {
    use super::Lock;

    #[test]
    fn a_lock_says_which_version_a_package_depends_on() {
        let lock = Lock::of(
            "version = 4\n\
             [[package]]\nname = \"a\"\nversion = \"0.1.0\"\ndependencies = [\"x 1.0.0\", \"y\", \"z 1.0.0 (git+https://e.org/z)\"]\n\
             [[package]]\nname = \"b\"\nversion = \"0.1.0\"\ndependencies = [\"x 1.0.0\", \"x 2.0.0\"]\n\
             [[package]]\nname = \"x\"\nversion = \"1.0.0\"\nsource = \"registry+r\"\n\
             [[package]]\nname = \"x\"\nversion = \"2.0.0\"\nsource = \"registry+r\"\n\
             [[package]]\nname = \"y\"\nversion = \"3.0.0\"\n\
             [[package]]\nname = \"z\"\nversion = \"1.0.0\"\nsource = \"git+https://e.org/z#0123456789\"\n\
             [[package]]\nname = \"z\"\nversion = \"1.0.0\"\nsource = \"registry+r\"\n",
        );
        let (a, b) = (lock.by_path("a")[0], lock.by_path("b")[0]);
        let of = |package, name| {
            let found = lock.dependencies(package, name).into_iter().map(|i| &lock.packages[i]);
            found.map(|p| format!("{} {}", p.version, p.source.as_deref().unwrap_or("path"))).collect::<Vec<_>>()
        };
        assert_eq!(of(a, "x"), ["1.0.0 registry+r"]);
        assert_eq!(of(a, "y"), ["3.0.0 path"]);
        assert_eq!(of(a, "z"), ["1.0.0 git+https://e.org/z#0123456789"]);
        assert_eq!(of(b, "x"), ["1.0.0 registry+r", "2.0.0 registry+r"]);
        assert_eq!((of(b, "y"), lock.by_path("x")), (Vec::new(), Vec::new()));
        assert_eq!(lock.by_member()["b"].len(), 2);
        assert_eq!(Lock::of("[[package").packages, []);
    }
}
