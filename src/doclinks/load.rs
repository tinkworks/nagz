//! The workspace as `cargo doc --workspace --no-deps` builds it, in rust-analyzer's database.
//!
//! rust-analyzer loads what an editor needs, which is more than a doc build sees: dev-dependencies, and the features only
//! they turn on. A link to either resolves in an editor and is broken in rustdoc, so both are taken out again before
//! anything is resolved. Whatever can't be loaded is an [`Error`]: rust-analyzer itself would go on without it.

use super::levels::Flags;
use super::{Error, config};
use ra_ap_cfg::{CfgAtom, CfgDiff};
use ra_ap_hir as hir;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::salsa::{Durability, Setter};
use ra_ap_ide_db::base_db::{self, FileSet, SourceDatabase, SourceRoot};
use ra_ap_load_cargo::{LoadCargoConfig, ProcMacroServerChoice, load_workspace};
use ra_ap_paths::{AbsPathBuf, Utf8PathBuf};
use ra_ap_project_model::{CargoConfig, CfgOverrides, ProjectManifest, ProjectWorkspace, ProjectWorkspaceKind, RustLibSource};
use ra_ap_vfs::{Vfs, VfsPath};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: HashSet<String>,
    workspace_root: PathBuf,
    resolve: Resolve,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    manifest_path: PathBuf,
    targets: Vec<Target>,
    features: HashMap<String, Vec<String>>,
}

#[derive(Deserialize, Clone)]
struct Target {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
    doc: bool,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<Dep>,
}

#[derive(Deserialize)]
struct Dep {
    /// The id of its package.
    pkg: String,
    /// The name the crate has in code.
    name: String,
    #[serde(rename = "dep_kinds")]
    kinds: Vec<DepKind>,
}

#[derive(Deserialize)]
struct DepKind {
    kind: Option<String>,
}

impl Target {
    fn is_bin(&self) -> bool {
        self.kind.iter().any(|k| k == "bin")
    }

    fn is_lib(&self) -> bool {
        self.kind.iter().any(|k| matches!(k.as_str(), "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro"))
    }
}

/// A crate `cargo doc` documents.
pub(super) struct Crate {
    pub(super) krate: hir::Crate,
    /// Cargo documents a binary with its private items, whatever it was asked.
    pub(super) bin: bool,
    pub(super) flags: Flags,
}

/// A loaded workspace.
pub(super) struct Workspace {
    pub(super) db: RootDatabase,
    pub(super) vfs: Vfs,
    pub(super) root: PathBuf,
    pub(super) crates: Vec<Crate>,
    /// What cargo documents and this doesn't read.
    pub(super) gaps: Vec<String>,
}

impl Workspace {
    /// What to call a file: its path in the workspace.
    pub(super) fn name_of(&self, file: hir::HirFileId) -> String {
        let path = self.vfs.file_path(file.original_file(&self.db).file_id(&self.db)).to_string();
        let root = self.root.display().to_string();
        path.strip_prefix(&root).map_or(path.clone(), |p| p.trim_start_matches('/').to_owned())
    }
}

/// The output of cargo in `root`.
fn cargo(root: &Path, args: &[&str]) -> Result<String, Error> {
    let load = |why: String| Error::Load(format!("cargo {}: {why}", args.join(" ")));
    let out = Command::new("cargo").args(args).current_dir(root).output().map_err(|e| load(e.to_string()))?;
    if !out.status.success() {
        return Err(load(String::from_utf8_lossy(&out.stderr).trim().to_owned()));
    }
    String::from_utf8(out.stdout).map_err(|e| load(e.to_string()))
}

/// The features a doc build turns on, by the directory of the package: `cargo metadata` has those of the
/// dev-dependencies too, `cargo tree -e normal,build` doesn't.
fn features(tree: &str, dirs: &[&Path]) -> HashMap<PathBuf, HashSet<String>> {
    let mut on: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    for line in tree.lines() {
        // `name v0.1.0 (/dir) (proc-macro)|a,b (*)`
        let Some((package, features)) = line.rsplit_once('|') else { continue };
        let Some(dir) = dirs.iter().find(|d| package.contains(&format!("({})", d.display()))) else { continue };
        let features = features.trim_end_matches("(*)").trim().split(',').filter(|f| !f.is_empty());
        on.entry(dir.to_path_buf()).or_default().extend(features.map(str::to_owned));
    }
    on
}

/// The targets of `package` that `cargo doc` documents: its library, and the binaries that don't share its name.
fn documented<'a>(package: &'a Package, on: &HashSet<String>) -> Vec<&'a Target> {
    let lib = package.targets.iter().find(|t| t.is_lib());
    let shadowed = |t: &Target| t.is_bin() && lib.is_some_and(|l| l.name.replace('-', "_") == t.name.replace('-', "_"));
    let wanted = |t: &&Target| t.doc && (t.is_lib() || t.is_bin()) && !shadowed(t) && t.required_features.iter().all(|f| on.contains(f));
    package.targets.iter().filter(wanted).collect()
}

/// The tests, examples and benches of `package` with `doc = true`, which `cargo doc` documents too.
fn documented_others<'a>(package: &'a Package, on: &HashSet<String>) -> impl Iterator<Item = &'a Target> {
    let wanted = |t: &&Target| t.doc && !t.is_lib() && !t.is_bin() && t.required_features.iter().all(|f| on.contains(f));
    package.targets.iter().filter(wanted)
}

/// The directories for binaries of the package in `dir` that are there and can't be listed: cargo goes on without them.
fn unlisted_binaries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    let all = dir.join("src/bin");
    let inside = std::fs::read_dir(&all).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir());
    let dirs: Vec<PathBuf> = inside.chain([all]).collect();
    let closed = |d: &PathBuf| std::fs::read_dir(d).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
    dirs.into_iter().filter(closed)
}

/// Loads the workspace that `root` is in. `packages`: only these are checked, all when empty.
pub(super) fn load(root: &Path, packages: &[String], args: &config::Flags) -> Result<Workspace, Error> {
    let text = cargo(root, &["metadata", "--format-version", "1"])?;
    let metadata: Metadata = serde_json::from_str(&text).map_err(|e| Error::Load(format!("cargo metadata: {e}")))?;
    let members: Vec<&Package> = metadata.packages.iter().filter(|p| metadata.workspace_members.contains(&p.id)).collect();
    if let Some(unknown) = packages.iter().find(|n| !members.iter().any(|p| p.name == **n)) {
        return Err(Error::Argument(format!("no package {unknown} in the workspace")));
    }
    let dir = |p: &Package| p.manifest_path.parent().unwrap_or(Path::new("")).to_path_buf();
    let dirs: Vec<PathBuf> = members.iter().map(|p| dir(p)).collect();
    let tree = cargo(root, &["tree", "--workspace", "-e", "normal,build", "--prefix", "none", "-f", "{p}|{f}"])?;
    let on = features(&tree, &dirs.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    if let Some(missing) = dirs.iter().find(|d| !on.contains_key(*d)) {
        return Err(Error::Load(format!("cargo tree doesn't name the package in {}", missing.display())));
    }

    let read = |p: &Path| std::fs::read_to_string(p).map_err(|e| Error::Load(format!("{}: {e}", p.display())));
    let workspace_manifest = read(&metadata.workspace_root.join("Cargo.toml"))?;
    let manifest = workspace_manifest.parse::<toml::Table>().map_err(|e| Error::Load(format!("the workspace's Cargo.toml: {e}")))?;
    let asserts = |p: &Package| args.profile.debug_assertions(&manifest, &p.name, metadata.workspace_members.contains(&p.id));
    let without: Vec<&Package> = metadata.packages.iter().filter(|p| !asserts(p)).collect();
    let (mut db, vfs) = database(&metadata.workspace_root, &without.iter().map(|p| p.name.as_str()).collect::<Vec<_>>())?;
    let cfgs = cfg_args(&args.rustdoc);
    let mut crates = Vec::new();
    let mut gaps = Vec::new();
    for (package, dir) in members.iter().zip(&dirs) {
        let on = &on[dir];
        let targets = documented(package, on);
        let mut flags = Flags::from_manifest(&read(&package.manifest_path)?, &workspace_manifest)
            .map_err(|e| Error::Load(format!("{}: {e}", package.manifest_path.display())))?;
        flags.add_args(&args.rustdoc);
        let dev_only = dev_only(&metadata, package);
        let feature = |f: &String| CfgAtom::KeyValue { key: hir::Symbol::intern("feature"), value: hir::Symbol::intern(f) };
        let mut off: Vec<CfgAtom> = package.features.keys().filter(|f| !on.contains(*f)).map(feature).collect();
        off.extend(args.rustc_only.iter().filter(|c| !cfgs.contains(c)).cloned());
        let selected = packages.is_empty() || packages.contains(&package.name);
        if selected {
            let others = documented_others(package, on);
            gaps.extend(others.map(|t| format!("{}: not read: {} with `doc = true`", t.src_path.display(), t.kind.join(", "))));
            gaps.extend(unlisted_binaries(dir).map(|d| format!("{}: not read: the directory can't be listed", d.display())));
        }
        for target in &package.targets {
            let found = crates_of(&db, &vfs, target);
            let wanted = targets.iter().any(|t| t.src_path == target.src_path && t.name == target.name);
            if found.is_empty() && wanted {
                return Err(Error::Load(format!("{} ({}) isn't loaded", package.name, target.src_path.display())));
            }
            for krate in found {
                as_documented(&mut db, krate, &off, &cfgs, &dev_only);
                if wanted && selected {
                    crates.push(Crate { krate: krate.into(), bin: target.is_bin(), flags: flags.clone() });
                }
            }
        }
    }
    // As a dependency it has other items than in its own docs, and there is one of it here.
    let others = |p: &Package| packages.is_empty() || packages.iter().any(|n| *n != p.name);
    for package in without.into_iter().filter(|p| metadata.is_dependency_of_member(p) && others(p)) {
        let libs = package.targets.iter().filter(|t| t.is_lib()).flat_map(|t| crates_of(&db, &vfs, t));
        if libs.into_iter().any(|k| hir::attach_db(&db, || has_cfg(&db, k.into(), "debug_assertions"))) {
            let why = "the profile builds it without `debug_assertions` for the crates that use it, and rustdoc documents it with";
            gaps.push(format!("{}: {why}: links from other crates to what depends on it can be wrong", package.name));
        }
    }
    if crates.is_empty() && gaps.is_empty() {
        return Err(Error::Load("cargo doc has no crate to document here".into()));
    }
    Ok(Workspace { db, vfs, root: metadata.workspace_root, crates, gaps })
}

impl Metadata {
    /// Whether `package` is in the workspace, and more than the tests of another package there use it.
    fn is_dependency_of_member(&self, package: &Package) -> bool {
        let is_member = |id: &String| self.workspace_members.contains(id);
        let mut deps = self.resolve.nodes.iter().filter(|n| is_member(&n.id)).flat_map(|n| &n.deps);
        is_member(&package.id) && deps.any(|d| d.pkg == package.id && d.kinds.iter().any(|k| k.kind.as_deref() != Some("dev")))
    }
}

/// Whether the source of `krate` has a `#[cfg]` with `name` in it; not only a `cfg!`, which no item depends on.
fn has_cfg(db: &RootDatabase, krate: hir::Crate, name: &str) -> bool {
    let modules = krate.modules(db).into_iter().map(|m| m.definition_source(db).file_id.original_file(db));
    let included = super::macro_calls(db, krate).into_iter().filter_map(|call| call.loc(db).include_file_id(db, call));
    let files: BTreeSet<_> = modules.chain(included).map(|f| f.file_id(db)).collect();
    files.into_iter().any(|file| {
        let text = db.file_text(file).text(db);
        text.match_indices(name).any(|(at, _)| text[..at].rfind("cfg").is_some_and(|cfg| !text[cfg..].starts_with("cfg!")))
    })
}

/// The names by which only `package`'s tests, examples and benches know a crate.
fn dev_only(metadata: &Metadata, package: &Package) -> HashSet<String> {
    let node = metadata.resolve.nodes.iter().find(|n| n.id == package.id);
    let deps = node.iter().flat_map(|n| &n.deps);
    deps.filter(|d| d.kinds.iter().all(|k| k.kind.as_deref() == Some("dev"))).map(|d| d.name.clone()).collect()
}

/// The crates whose root is `target`'s file.
fn crates_of(db: &RootDatabase, vfs: &Vfs, target: &Target) -> Vec<base_db::Crate> {
    let Ok(path) = Utf8PathBuf::from_path_buf(target.src_path.clone()) else { return Vec::new() };
    let Some((file, _)) = AbsPathBuf::try_from(path).ok().and_then(|p| vfs.file_id(&VfsPath::from(p))) else { return Vec::new() };
    let name = target.name.replace('-', "_");
    let same = |k: &base_db::Crate| {
        let named = k.extra_data(db).display_name.as_ref().is_some_and(|n| n.crate_name().as_str() == name);
        named && k.data(db).root_file_id == file
    };
    base_db::all_crates(db).iter().copied().filter(same).collect()
}

/// Gives `krate` the `cfg`s and dependencies rustdoc builds it with. `off`: the `cfg`s it has only in other builds.
fn as_documented(db: &mut RootDatabase, krate: base_db::Crate, off: &[CfgAtom], cfgs: &[CfgAtom], dev_only: &HashSet<String>) {
    let mut options = krate.cfg_options(db).clone();
    let mut enable = vec![CfgAtom::Flag(hir::Symbol::intern("doc")), debug_assertions()];
    enable.extend(cfgs.iter().cloned());
    let mut disable = vec![CfgAtom::Flag(hir::Symbol::intern("rust_analyzer"))];
    disable.extend(off.iter().cloned());
    options.apply_diff(CfgDiff::new(enable, disable));
    krate.set_cfg_options(db).to(options);
    if !dev_only.is_empty() {
        let mut data = krate.data(db).clone();
        data.dependencies.retain(|d| !dev_only.contains(d.name.as_str()));
        krate.set_data(db).to(data);
    }
}

fn debug_assertions() -> CfgAtom {
    CfgAtom::Flag(hir::Symbol::intern("debug_assertions"))
}

/// The `--cfg` arguments in `RUSTDOCFLAGS`.
fn cfg_args(args: &[String]) -> Vec<CfgAtom> {
    let next = args.iter().zip(args.iter().skip(1)).filter(|(a, _)| *a == "--cfg").map(|(_, v)| v.as_str());
    let joined = args.iter().filter_map(|a| a.strip_prefix("--cfg="));
    next.chain(joined).map(config::atom).collect()
}

/// rust-analyzer's database of the workspace at `root`. rust-analyzer goes on when a part fails (a build script, the
/// standard library's source, the proc macros); here each is an error.
/// `without`: the packages rustc builds without `debug_assertions`.
fn database(root: &Path, without: &[&str]) -> Result<(RootDatabase, Vfs), Error> {
    let load = |what: &str, why: &dyn std::fmt::Display| Error::Load(format!("{what}: {why}"));
    let utf8 = Utf8PathBuf::from_path_buf(root.to_path_buf()).map_err(|p| load("not UTF-8", &p.display()))?;
    let path = AbsPathBuf::try_from(utf8).map_err(|p| load("not an absolute path", &p))?;
    // Off unless said: rust-analyzer asks for rustc's `cfg`s with `-O`.
    let cfg_overrides = CfgOverrides {
        global: CfgDiff::new(vec![debug_assertions()], Vec::new()),
        selective: without.iter().map(|&name| (name.to_owned(), CfgDiff::new(Vec::new(), vec![debug_assertions()]))).collect(),
    };
    let config = CargoConfig { sysroot: Some(RustLibSource::Discover), cfg_overrides, ..CargoConfig::default() };
    let manifest = ProjectManifest::from_manifest_file(path.join("Cargo.toml")).map_err(|e| load("the manifest", &e))?;
    let mut workspace = ProjectWorkspace::load(manifest, &config, &|_| {}).map_err(|e| load("the workspace", &format!("{e:#}")))?;
    if let ProjectWorkspaceKind::Cargo { error: Some(e), .. } = &workspace.kind {
        return Err(load("cargo metadata", &format!("{e:#}")));
    }
    if workspace.rustc_cfg.is_empty() {
        return Err(load("rustc --print cfg", &"no answer"));
    }
    if workspace.sysroot.rust_lib_src_root().is_none() || workspace.sysroot.is_rust_lib_src_empty() {
        let why = workspace.sysroot.error().unwrap_or("not installed").to_owned();
        return Err(load("the standard library's source (`rustup component add rust-src`)", &why));
    }
    let scripts = workspace.run_build_scripts(&config, &|_| {}).map_err(|e| load("cargo check", &format!("{e:#}")))?;
    if let Some(why) = scripts.error() {
        return Err(load("cargo check, for the build scripts and proc macros, failed", &why));
    }
    workspace.set_build_scripts(scripts);
    let options = LoadCargoConfig {
        load_out_dirs_from_check: true,
        with_proc_macro_server: ProcMacroServerChoice::Sysroot,
        prefill_caches: false,
        num_worker_threads: 1,
        proc_macro_processes: 1,
    };
    let (mut db, vfs, server) =
        load_workspace(workspace, &config.extra_env, &options).map_err(|e| load("the workspace", &format!("{e:#}")))?;
    join_packages(&mut db, &vfs);
    // rustc skips a byte order mark; rust-analyzer's parser doesn't, and takes the file's first attribute for something else.
    for (file, _) in vfs.iter() {
        let text = db.file_text(file).text(&db).strip_prefix('\u{feff}').map(str::to_owned);
        if let Some(text) = text {
            db.set_file_text(file, &text);
        }
    }
    // Crates with a proc macro keep the server alive; a workspace without one may have none.
    let macros: BTreeSet<_> = base_db::all_crates(&db)
        .iter()
        .filter(|k| k.data(&db).target_kind.is_proc_macro())
        .filter_map(|k| Some(k.extra_data(&db).display_name.as_ref()?.to_string()))
        .collect();
    if let (None, Some(first)) = (server, macros.first()) {
        return Err(load("the proc macro server didn't start, needed for", first));
    }
    Ok((db, vfs))
}

/// Puts the files of the workspace's packages in one source root. rust-analyzer has one for each, and finds no file across
/// two: not a `#[path]` module in another package's directory, nor an `include!` of its file.
fn join_packages(db: &mut RootDatabase, vfs: &Vfs) {
    let mut first = None;
    let mut files = FileSet::default();
    let mut ids = Vec::new();
    for (file, path) in vfs.iter() {
        let id = db.file_source_root(file).source_root_id(db);
        if !db.source_root(id).source_root(db).is_library {
            first.get_or_insert(id);
            files.insert(file, path.clone());
            ids.push(file);
        }
    }
    let Some(root) = first else { return };
    for file in ids {
        db.set_file_source_root_with_durability(file, root, Durability::LOW);
    }
    db.set_source_root_with_durability(root, SourceRoot::new_local(files).into(), Durability::LOW);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_features_of_a_doc_build() {
        let tree = "a v0.1.0 (/w/a)|default,x\nserde v1.0.0|derive\na v0.1.0 (/w/a)|default,y (*)\nm v0.1.0 (proc-macro) (/w/m)|\n";
        let on = features(tree, &[Path::new("/w/a"), Path::new("/w/m")]);
        let of = |dir: &str| on[Path::new(dir)].iter().map(String::as_str).collect::<BTreeSet<_>>();
        assert_eq!(of("/w/a"), BTreeSet::from(["default", "x", "y"]));
        assert_eq!(of("/w/m"), BTreeSet::new());
        assert_eq!(on.len(), 2);
    }

    #[test]
    fn documents_the_targets_cargo_doc_does() {
        let target = |name: &str, kind: &str, doc, required: &[&str]| Target {
            name: name.into(),
            kind: vec![kind.into()],
            src_path: PathBuf::from(name),
            doc,
            required_features: required.iter().map(|&f| f.to_owned()).collect(),
        };
        let package = Package {
            id: String::new(),
            name: "a-b".into(),
            manifest_path: PathBuf::new(),
            features: HashMap::new(),
            targets: vec![
                target("a_b", "lib", true, &[]),
                target("a-b", "bin", true, &[]),
                target("tool", "bin", true, &[]),
                target("quiet", "bin", false, &[]),
                target("extra", "bin", true, &["extra"]),
                target("t", "test", true, &[]),
            ],
        };
        let names = |on: &[&str]| -> Vec<&str> {
            documented(&package, &on.iter().map(|&f| f.to_owned()).collect()).iter().map(|t| t.name.as_str()).collect()
        };
        assert_eq!(names(&[]), ["a_b", "tool"]);
        assert_eq!(names(&["extra"]), ["a_b", "tool", "extra"]);
        assert_eq!(documented_others(&package, &HashSet::new()).map(|t| t.name.as_str()).collect::<Vec<_>>(), ["t"]);
    }

    #[test]
    fn reads_cfg_arguments() {
        let args = ["--cfg", "docsrs", "-D", "warnings", "--cfg=key=\"v\""].map(str::to_owned);
        let cfgs: Vec<String> = cfg_args(&args).iter().map(ToString::to_string).collect();
        assert_eq!(cfgs, ["docsrs", "key = \"v\""]);
    }
}
