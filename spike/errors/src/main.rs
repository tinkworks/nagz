//! Spike: compile errors of a cargo workspace for one target, without `cargo build` or `cargo check`, from
//! rust-analyzer's crates. The README has the results.
//!
//! `nagz-errors <root> [--target T] [--features a,b | --all-features] [--no-default-features] [--package P]...
//!  [--changed FILE]... [--edit FILE=NEW]... [--times N] [--no-test] [--no-build-scripts] [--threads N] [--json]`

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use ra_ap_hir as hir;
use ra_ap_project_model::CargoFeatures;

mod check;
mod codes;
mod load;
mod more;
mod paths;
mod report;

use check::Checker;
use load::{Loaded, Options};
use report::{NotChecked, Report};

#[derive(Debug, PartialEq, Eq)]
struct Args {
    root: PathBuf,
    target: Option<String>,
    features: CargoFeatures,
    packages: Vec<String>,
    changed: Vec<PathBuf>,
    edits: Vec<(PathBuf, PathBuf)>,
    times: usize,
    test: bool,
    build_scripts: bool,
    threads: usize,
    json: bool,
}

fn main() -> ExitCode {
    match parse(std::env::args().skip(1)).and_then(|args| run(&args)) {
        Ok(report) => ExitCode::from(report.exit_code()),
        Err(error) => {
            eprintln!("nagz-errors: {error}");
            ExitCode::from(2)
        }
    }
}

fn parse(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut args = args;
    let mut parsed = Args {
        root: PathBuf::new(),
        target: None,
        features: CargoFeatures::All,
        packages: Vec::new(),
        changed: Vec::new(),
        edits: Vec::new(),
        times: 1,
        test: true,
        build_scripts: true,
        threads: std::thread::available_parallelism().map_or(1, usize::from).min(6),
        json: false,
    };
    let (mut features, mut all, mut no_default) = (Vec::new(), false, false);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--target" => parsed.target = Some(value()?),
            "--features" => features.extend(value()?.split(',').map(str::to_owned)),
            "--all-features" => all = true,
            "--no-default-features" => no_default = true,
            "--package" => parsed.packages.push(value()?),
            "--changed" => parsed.changed.push(value()?.into()),
            "--edit" => {
                let both = value()?;
                let (file, new) = both.split_once('=').ok_or("--edit needs FILE=NEW")?;
                parsed.edits.push((file.into(), new.into()));
            }
            "--times" => parsed.times = value()?.parse().map_err(|e| format!("--times: {e}"))?,
            "--threads" => parsed.threads = value()?.parse().map_err(|e| format!("--threads: {e}"))?,
            "--no-test" => parsed.test = false,
            "--no-build-scripts" => parsed.build_scripts = false,
            "--json" => parsed.json = true,
            _ if !arg.starts_with('-') && parsed.root.as_os_str().is_empty() => parsed.root = arg.clone().into(),
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    if parsed.root.as_os_str().is_empty() {
        return Err("which workspace? nagz-errors <root>".to_owned());
    }
    if all && (no_default || !features.is_empty()) {
        return Err("--all-features with --features or --no-default-features".to_owned());
    }
    if !all {
        parsed.features = CargoFeatures::Selected { features, no_default_features: no_default };
    }
    Ok(parsed)
}

fn run(args: &Args) -> Result<Report, String> {
    let time = |what: &str, start: Instant| {
        eprintln!("nagz-errors: {what}: {:.2} s", start.elapsed().as_secs_f64());
    };
    let root = std::fs::canonicalize(&args.root).map_err(|e| format!("{}: {e}", args.root.display()))?;
    let options = Options {
        root: root.clone(),
        target: args.target.clone(),
        features: args.features.clone(),
        test: args.test,
        build_scripts: args.build_scripts,
    };
    let mut loaded = load::load(&options, &time)?;
    let start = Instant::now();
    let mut report = check_once(&loaded, &root, args, &args.changed)?;
    time("check", start);
    print(&report, args.json);

    for (file, new) in &args.edits {
        let file = std::fs::canonicalize(root.join(file)).map_err(|e| format!("{}: {e}", file.display()))?;
        let text = std::fs::read_to_string(new).map_err(|e| format!("{}: {e}", new.display()))?;
        for n in 0..args.times {
            // A different text each time, so that nothing is answered from the run before.
            load::edit(&mut loaded, &file, format!("{text}\n// nagz-errors {n}\n"))?;
            let start = Instant::now();
            report = check_once(&loaded, &root, args, std::slice::from_ref(&file))?;
            time(&format!("edit {n} of {}, {} crates", file.display(), report.counts.crates), start);
        }
        print(&report, args.json);
    }
    Ok(report)
}

/// The crates of `changed` and those that use them, or every crate.
fn check_once(loaded: &Loaded, root: &Path, args: &Args, changed: &[PathBuf]) -> Result<Report, String> {
    let checker = Checker { vfs: &loaded.vfs, root, crates: &loaded.crates };
    let mut first = Report::default();
    let mut crates = hir::attach_db(&loaded.db, || checker.crates(&loaded.db, &mut first));
    if !args.packages.is_empty() {
        if let Some(missing) = args.packages.iter().find(|p| !crates.iter().any(|(_, i)| i.package == **p)) {
            return Err(format!("no crate of package {missing} in this workspace"));
        }
        crates.retain(|(_, info)| args.packages.contains(&info.package));
    }
    if !changed.is_empty() {
        let files = changed
            .iter()
            .map(|f| std::fs::canonicalize(root.join(f)).map_err(|e| format!("{}: {e}", f.display())))
            .collect::<Result<Vec<_>, _>>()?;
        crates = check::affected(loaded, &crates, &files)?;
    }
    let mut report = checker.check(&loaded.db, &crates, args.threads);
    report.not_checked.extend(loaded.not_checked.iter().cloned());
    report.not_checked.append(&mut first.not_checked);
    let half = if args.test {
        "libraries and binaries without cfg(test), which a run with --no-test checks"
    } else {
        "unit tests, integration tests, examples and benches with cfg(test)"
    };
    report.not_checked.push(NotChecked::whole("cfg-test", half.to_owned()));
    report.sort();
    Ok(report)
}

fn print(report: &Report, json: bool) {
    if json {
        println!("{}", report.json());
    } else {
        for f in &report.findings {
            let p = &f.place;
            println!("{}:{}:{}: {} [{}] {} ({})", p.file, p.line, p.column, f.code, f.source, f.message, f.krate);
        }
        for n in &report.not_checked {
            let at = n.place.as_ref().map_or_else(String::new, |p| format!("{}:{}:{}: ", p.file, p.line, p.column));
            println!("{at}not checked: {}: {}", n.kind, n.reason);
        }
    }
    eprintln!("nagz-errors: {}", report.verdict());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Result<Args, String> {
        parse(v.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn a_root_is_needed_and_an_unknown_flag_is_an_error() {
        assert!(args(&[]).is_err());
        assert!(args(&["/x", "--nope"]).is_err());
        assert!(args(&["/x", "--target"]).is_err());
        assert!(args(&["/x", "--all-features", "--features", "a"]).is_err());
    }

    #[test]
    fn features_and_edits_are_read() {
        let parsed = args(&["/x", "--features", "a,b", "--edit", "f.rs=/tmp/f.rs"]).expect("arguments");
        let features = vec!["a".to_owned(), "b".to_owned()];
        assert_eq!(parsed.features, CargoFeatures::Selected { features, no_default_features: false });
        assert_eq!(parsed.edits, [(PathBuf::from("f.rs"), PathBuf::from("/tmp/f.rs"))]);
        assert!(matches!(args(&["/x", "--all-features"]).expect("arguments").features, CargoFeatures::All));
    }
}
