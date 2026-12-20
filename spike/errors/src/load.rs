//! Loads a cargo workspace for one target and one feature set, and says what of it did not load.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use ra_ap_hir::ChangeWithProcMacros;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{SourceDatabase as _, SourceRoot};
use ra_ap_load_cargo::{LoadCargoConfig, ProcMacroServerChoice, load_workspace};
use ra_ap_paths::{AbsPathBuf, Utf8PathBuf};
use ra_ap_project_model::{CargoConfig, CargoFeatures, ProjectManifest, ProjectWorkspace, ProjectWorkspaceKind, RustLibSource};
use ra_ap_vfs::file_set::FileSet;
use ra_ap_vfs::{Vfs, VfsPath};

use crate::report::NotChecked;

pub struct Options {
    pub root: PathBuf,
    pub target: Option<String>,
    pub features: CargoFeatures,
    pub test: bool,
    pub build_scripts: bool,
}

/// What cargo says about the target (library, binary, test...) whose main file this is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrateInfo {
    pub package: String,
    /// The `required-features` that are off: cargo doesn't build this target, so its errors don't count.
    pub missing_features: Vec<String>,
}

pub struct Loaded {
    pub db: RootDatabase,
    pub vfs: Vfs,
    /// By the target's main file.
    pub crates: HashMap<PathBuf, CrateInfo>,
    pub not_checked: Vec<NotChecked>,
}

pub fn load(options: &Options, time: &dyn Fn(&str, Instant)) -> Result<Loaded, String> {
    let config = CargoConfig {
        all_targets: true,
        set_test: options.test,
        features: options.features.clone(),
        target: options.target.clone(),
        sysroot: Some(RustLibSource::Discover),
        ..CargoConfig::default()
    };
    let root = Utf8PathBuf::from_path_buf(options.root.clone()).map_err(|p| format!("{} is not UTF-8", p.display()))?;
    let root = AbsPathBuf::try_from(root).map_err(|p| format!("{p} is not absolute"))?;
    let mut not_checked = Vec::new();

    let start = Instant::now();
    let manifest = ProjectManifest::discover_single(&root).map_err(|e| format!("{e:#}"))?;
    let mut workspace = ProjectWorkspace::load(manifest, &config, &|_| {}).map_err(|e| format!("{e:#}"))?;
    time("cargo metadata, sysroot and cfg", start);
    let ProjectWorkspaceKind::Cargo { cargo, error, .. } = &workspace.kind else {
        return Err("not a cargo workspace".to_owned());
    };
    if let Some(error) = error {
        // rust-analyzer goes on without dependencies; every answer after that would be a guess.
        return Err(format!("cargo metadata failed, the dependencies are not known: {error:#}"));
    }
    if let Some(error) = workspace.sysroot.error() {
        return Err(format!("the standard library did not load: {error}"));
    }
    if workspace.rustc_cfg.is_empty() {
        return Err("rustc gave no cfg for the target".to_owned());
    }
    let mut crates = HashMap::new();
    for package in cargo.packages().filter(|&p| cargo[p].is_member) {
        let data = &cargo[package];
        for &target in &data.targets {
            let target = &cargo[target];
            let missing = missing_features(&target.required_features, &data.active_features);
            let info = CrateInfo { package: data.name.clone(), missing_features: missing };
            crates.insert(PathBuf::from(target.root.as_str()), info);
        }
    }

    if options.build_scripts {
        let start = Instant::now();
        let scripts = workspace.run_build_scripts(&config, &|_| {}).map_err(|e| format!("{e:#}"))?;
        time("build scripts and proc macros", start);
        if let Some(error) = scripts.error() {
            not_checked.extend(failures(error).map(|e| NotChecked::whole("build-script", e)));
        }
        workspace.set_build_scripts(scripts);
    } else {
        let reason = "build scripts and proc macros were not built (--no-build-scripts)".to_owned();
        not_checked.push(NotChecked::whole("build-script", reason));
    }

    let start = Instant::now();
    let load = LoadCargoConfig {
        load_out_dirs_from_check: false, // done above, where a failure is seen
        with_proc_macro_server: ProcMacroServerChoice::Sysroot,
        prefill_caches: false,
        num_worker_threads: 1,
        proc_macro_processes: 1,
    };
    let (mut db, vfs, proc_macros) = load_workspace(workspace, &config.extra_env, &load).map_err(|e| format!("{e:#}"))?;
    join_local_roots(&mut db, &vfs);
    time("read the files and the crate graph", start);
    if proc_macros.is_none() {
        let reason = "no proc macro server: no derive or attribute macro expands".to_owned();
        not_checked.push(NotChecked::whole("proc-macro", reason));
    }
    Ok(Loaded { db, vfs, crates, not_checked })
}

/// Puts every package of the workspace in one source root. rust-analyzer gives each package its own and follows no
/// `#[path = "../../other/src/x.rs"]` from one to another, which rustc does.
fn join_local_roots(db: &mut RootDatabase, vfs: &Vfs) {
    let (mut local, mut libraries) = (FileSet::default(), BTreeMap::<u32, FileSet>::new());
    for (file, path) in vfs.iter() {
        let root = db.file_source_root(file).source_root_id(db);
        let is_library = db.source_root(root).source_root(db).is_library;
        let set = if is_library { libraries.entry(root.0).or_default() } else { &mut local };
        set.insert(file, path.clone());
    }
    let mut roots = vec![SourceRoot::new_local(local)];
    roots.extend(libraries.into_values().map(SourceRoot::new_library));
    let mut change = ChangeWithProcMacros::default();
    change.set_roots(roots);
    db.apply_change(change);
}

/// Replaces a file's text in memory, as an editor or a daemon that sees the change would.
pub fn edit(loaded: &mut Loaded, path: &Path, text: String) -> Result<(), String> {
    let vpath = Utf8PathBuf::from_path_buf(path.to_path_buf())
        .ok()
        .and_then(|p| AbsPathBuf::try_from(p).ok())
        .map(VfsPath::from)
        .ok_or_else(|| format!("{} is not an absolute UTF-8 path", path.display()))?;
    let (file, _) = loaded.vfs.file_id(&vpath).ok_or_else(|| format!("{} is in no loaded crate", path.display()))?;
    let mut change = ChangeWithProcMacros::default();
    change.change_file(file, Some(text));
    loaded.db.apply_change(change);
    Ok(())
}

fn missing_features(required: &[String], active: &[String]) -> Vec<String> {
    required.iter().filter(|f| !active.contains(f)).cloned().collect()
}

/// Which build scripts and proc macros failed, from cargo's output; all of it if it names none.
fn failures(output: &str) -> impl Iterator<Item = String> {
    let starts = ["error: failed to run custom build command", "error: could not compile"];
    let failed = output.lines().map(str::trim).filter(|l| starts.iter().any(|s| l.starts_with(s)));
    let mut failed: Vec<String> = failed.map(str::to_owned).collect();
    if failed.is_empty() {
        failed.push(output.trim().to_owned());
    }
    failed.into_iter()
}

#[cfg(test)]
mod tests {
    use super::{failures, missing_features};

    #[test]
    fn a_target_whose_required_features_are_off_names_them() {
        let s = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(missing_features(&s(&["a", "b"]), &s(&["a", "default"])), s(&["b"]));
        assert!(missing_features(&[], &s(&["a"])).is_empty());
    }

    #[test]
    fn a_failure_cargo_does_not_name_is_kept_whole() {
        let two = "error: failed to run custom build command for `a v1`\n  stdout\nerror: could not compile `b`\n";
        assert_eq!(failures(two).count(), 2);
        assert_eq!(failures("error: no space\n").collect::<Vec<_>>(), ["error: no space"]);
    }
}
