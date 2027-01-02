//! A workspace in rust-analyzer's database, for the lints on types and for `--doc-links`.

use ra_ap_cfg::{CfgAtom, CfgDiff};
use ra_ap_hir as hir;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::salsa::Durability;
use ra_ap_ide_db::base_db::{self, FileSet, SourceDatabase, SourceRoot};
use ra_ap_load_cargo::{LoadCargoConfig, ProcMacroServerChoice, load_workspace};
use ra_ap_paths::{AbsPathBuf, Utf8PathBuf};
use ra_ap_project_model::{
    CargoConfig, CargoFeatures, CfgOverrides, Package, PackageDependency, ProjectManifest, ProjectWorkspace, ProjectWorkspaceKind,
    RustLibSource,
};
use ra_ap_vfs::Vfs;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Which build of a workspace to load.
pub(crate) struct Build<'a> {
    /// The packages rustc builds without `debug_assertions`.
    pub(crate) without: &'a [&'a str],
    /// Every target, with `cfg(test)`, as `cargo clippy --all-targets` has it.
    pub(crate) tests: bool,
    pub(crate) threads: usize,
    /// What flags of cargo's say of it: none has the default features, for the target that cargo builds for.
    pub(crate) flags: Option<Flags>,
}

/// What a run with flags of cargo's tells cargo here. Which of the crates it compiles, and with which features, [`crate::units`] says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Flags {
    /// `host-tuple` for this machine.
    pub(crate) target: String,
    pub(crate) features: Vec<String>,
    pub(crate) all_features: bool,
    pub(crate) no_default_features: bool,
    pub(crate) profile: Option<String>,
    /// Whether the profile has `debug_assertions`: for the packages outside of the tree, as those in it have a word of their own.
    pub(crate) debug_assertions: bool,
    pub(crate) locked: bool,
    pub(crate) offline: bool,
}

impl Flags {
    fn set(self, config: &mut CargoConfig) {
        config.target = Some(self.target);
        // rust-analyzer gives `cargo check` the features that a package has by that very name, and `cargo metadata` all.
        let of_a_package = self.features.iter().filter(|f| f.contains('/')).flat_map(|f| ["--features".to_owned(), f.clone()]);
        config.extra_args = of_a_package.chain(self.profile.into_iter().flat_map(|p| ["--profile".to_owned(), p])).collect();
        // For `cargo check`, and for `cargo metadata`, which has its own.
        let of_the_lock = [(self.locked, "--locked"), (self.offline, "--offline")].into_iter().filter(|(given, _)| *given);
        config.metadata_extra_args = of_the_lock.map(|(_, flag)| flag.to_owned()).collect();
        config.extra_args.extend(config.metadata_extra_args.iter().cloned());
        config.features = if self.all_features {
            CargoFeatures::All
        } else {
            CargoFeatures::Selected { features: self.features, no_default_features: self.no_default_features }
        };
        if !self.debug_assertions {
            config.cfg_overrides.global = CfgDiff::new(Vec::new(), vec![debug_assertions()]);
        }
    }
}

pub(crate) fn debug_assertions() -> CfgAtom {
    CfgAtom::Flag(hir::Symbol::intern("debug_assertions"))
}

/// A workspace as cargo has it, its build scripts run, of which more than one database can be made.
pub(crate) struct Workspace {
    project: ProjectWorkspace,
    config: CargoConfig,
    threads: usize,
}

/// rust-analyzer's database of the workspace at `root`.
pub(crate) fn database(root: &Path, build: &Build<'_>) -> Result<(RootDatabase, Vfs), String> {
    workspace(root, build)?.database()
}

fn load(what: &str, why: &dyn std::fmt::Display) -> String {
    format!("{what}: {why}")
}

/// The workspace at `root`. rust-analyzer goes on when a part fails (a build script, the standard library's source, the proc macros); here
/// each is an error.
pub(crate) fn workspace(root: &Path, build: &Build<'_>) -> Result<Workspace, String> {
    let utf8 = Utf8PathBuf::from_path_buf(root.to_path_buf()).map_err(|p| load("not UTF-8", &p.display()))?;
    let path = AbsPathBuf::try_from(utf8).map_err(|p| load("not an absolute path", &p))?;
    // Off unless said: rust-analyzer asks for rustc's `cfg`s with `-O`.
    let cfg_overrides = CfgOverrides {
        global: CfgDiff::new(vec![debug_assertions()], Vec::new()),
        selective: build.without.iter().map(|&name| (name.to_owned(), CfgDiff::new(Vec::new(), vec![debug_assertions()]))).collect(),
    };
    let mut config = CargoConfig {
        all_targets: build.tests,
        set_test: build.tests,
        sysroot: Some(RustLibSource::Discover),
        cfg_overrides,
        ..CargoConfig::default()
    };
    if let Some(flags) = build.flags.clone() {
        flags.set(&mut config);
    }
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
    Ok(Workspace { project: workspace, config, threads: build.threads })
}

impl Workspace {
    /// The names by which only the tests, examples and benches of a package know a crate, by the package's directory. rust-analyzer gives these
    /// dependencies to its library and its binaries too, in every build. A package's dependency on itself, by which its tests turn a feature on, isn't
    /// among them: its binaries have its library in every build.
    pub(crate) fn dev_only(&self) -> HashMap<PathBuf, HashSet<String>> {
        let ProjectWorkspaceKind::Cargo { cargo, .. } = &self.project.kind else { return HashMap::new() };
        // `DepKind` is public in a private module, so only its name can be compared; `tests/types.rs` fails without a `Dev`.
        let is = |d: &PackageDependency, kind: &str| format!("{:?}", d.kind) == kind;
        let of = |package: Package| {
            let (dev, others): (Vec<_>, Vec<_>) =
                cargo[package].dependencies.iter().filter(|d| d.pkg != package).partition(|d| is(d, "Dev"));
            let is_dev_alone = |name: &String| !others.iter().any(|d| is(d, "Normal") && d.name == *name);
            let names: HashSet<String> = dev.into_iter().map(|d| d.name.clone()).filter(is_dev_alone).collect();
            let dir: &Path = cargo[package].manifest.parent().as_ref();
            (!names.is_empty()).then(|| (dir.to_path_buf(), names))
        };
        cargo.packages().filter_map(of).collect()
    }

    /// A new database of it, with the files as they are now.
    pub(crate) fn database(&self) -> Result<(RootDatabase, Vfs), String> {
        let options = LoadCargoConfig {
            load_out_dirs_from_check: true,
            with_proc_macro_server: ProcMacroServerChoice::Sysroot,
            prefill_caches: false,
            num_worker_threads: self.threads,
            proc_macro_processes: 1,
        };
        let (mut db, vfs, server) =
            load_workspace(self.project.clone(), &self.config.extra_env, &options).map_err(|e| load("the workspace", &format!("{e:#}")))?;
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
