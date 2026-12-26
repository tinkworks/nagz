//! The lints that are proven at least as correct as clippy's (#136): checked by default. Every other ported lint is in
//! preview ([`crate::preview`]).
//!
//! A lint is here only with its evidence in `scoreboard/proven.toml`, and only while the scoreboard, the property tests and
//! its own [`Lint::gap`] have no difference that the evidence doesn't explain: the tests of this module say so, on every
//! pull request. One that has a new difference leaves this list until it is settled.

use crate::Lint;

/// The proven lints, one on each line.
pub(crate) const PROVEN: &[Lint] = &[Lint::DeprecatedClippyCfgAttr, Lint::NonMinimalCfg, Lint::UnnecessaryClippyCfg];

#[cfg(test)]
mod tests {
    use super::PROVEN;
    use crate::Lint;
    use serde::Deserialize;
    use serde_json::Value;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    /// How many crates of crates.io a lint has to be compared on.
    const CRATES: u64 = 200;

    /// What `scoreboard/proven.toml` says of a lint.
    #[derive(Clone, Debug, Default, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Evidence {
        /// The toolchain whose clippy it was compared with: another one's may answer differently.
        toolchain: String,
        /// The comparison on crates.io: when, by which command, on how many crates, and how many findings both gave.
        date: String,
        command: String,
        crates: u64,
        both: u64,
        /// The findings there that only one of the two gave, each as `CRATE: nagz_only FILE:LINE` or `CRATE: clippy_only FILE:LINE`.
        #[serde(default)]
        differences: Vec<String>,
        #[serde(default)]
        explained: Vec<Explained>,
    }

    /// Differences in which nagz is right and clippy isn't.
    #[derive(Clone, Debug, Default, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Explained {
        /// Which: as [`differences`] writes them.
        at: Vec<String>,
        /// The smallest code that shows it: a file of the repository.
        repro: String,
        /// Why clippy is wrong, from the language's rules.
        why: String,
        /// The test that holds nagz to it.
        test: String,
        /// The issue at clippy's, or `none: ` and the reason.
        upstream: String,
    }

    /// What the repository says of the lints, besides the evidence.
    struct World {
        toolchain: String,
        /// `scoreboard/fixtures.json`, and each corpus's record by its name.
        fixtures: Value,
        corpora: BTreeMap<String, Value>,
        /// The entries of `KNOWN` in the property tests: tag, and lints (none for any lint).
        known: Vec<(String, Vec<String>)>,
        /// The lints whose findings are in a manifest (`OF_THE_MANIFEST` there), which an entry for any lint isn't about.
        of_the_manifest: Vec<String>,
        /// The lints that the crates of the property tests have findings of (`GENERATED`), and the names of the tests.
        generated: Vec<String>,
        tests: String,
    }

    fn read(path: &str) -> String {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    /// The texts in double quotes in `text`.
    fn quoted(text: &str) -> Vec<String> {
        text.split('"').skip(1).step_by(2).map(str::to_string).collect()
    }

    /// What is between `from` and the next `to` in `text`.
    fn within<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
        let rest = text.split_once(from).unwrap_or_else(|| panic!("no `{from}`")).1;
        rest.split_once(to).unwrap_or_else(|| panic!("no `{to}` after `{from}`")).0
    }

    /// The entries of `const KNOWN` in the text of `tests/props/vs_clippy.rs`.
    fn known_in(text: &str) -> Vec<(String, Vec<String>)> {
        let entries = within(text, "const KNOWN: &[Known] = &[", "\n];");
        entries.split("Known {").skip(1).map(|e| (within(e, "tag: \"", "\"").to_string(), quoted(within(e, "lints: &[", "]")))).collect()
    }

    /// Every Rust file below `dir`, in one text.
    fn sources(dir: &Path, out: &mut String) {
        for entry in std::fs::read_dir(dir).expect("a directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push_str(&std::fs::read_to_string(&path).expect("a file"));
            }
        }
    }

    fn world() -> World {
        let json = |path: &str| serde_json::from_str(&read(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
        let mut corpora = BTreeMap::new();
        for entry in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("scoreboard")).expect("scoreboard/") {
            let path = entry.expect("an entry").path();
            if path.extension().is_some_and(|e| e == "pin") {
                let name = path.file_stem().and_then(|n| n.to_str()).expect("a name").to_string();
                corpora.insert(name.clone(), json(&format!("scoreboard/{name}.json")));
            }
        }
        let mut tests = String::new();
        for dir in ["src", "tests"] {
            sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join(dir), &mut tests);
        }
        World {
            toolchain: within(&read("rust-toolchain.toml"), "channel = \"", "\"").to_string(),
            fixtures: json("scoreboard/fixtures.json"),
            corpora,
            known: known_in(&read("tests/props/vs_clippy.rs")),
            of_the_manifest: quoted(within(&read("tests/props/vs_clippy.rs"), "const OF_THE_MANIFEST: &[&str] = &[", "];")),
            generated: quoted(within(&read("tests/props/model.rs"), "const GENERATED: &[&str] = &[", "\n];")),
            tests,
        }
    }

    /// Every difference between nagz and clippy that the repository knows of `lint`, and `gap` when it has one.
    fn differences(lint: &str, gap: &str, evidence: &Evidence, world: &World) -> Vec<String> {
        let mut out = evidence.differences.clone();
        for (name, record) in &world.corpora {
            for host in record["hosts"].as_object().into_iter().flat_map(serde_json::Map::values) {
                for (kind, side) in
                    [("levels", "nagz_only"), ("levels", "clippy_only"), ("force-warn", "nagz_only"), ("force-warn", "clippy_only")]
                {
                    let sites = host[kind][lint][side].as_array().into_iter().flatten().filter_map(Value::as_str);
                    out.extend(sites.map(|site| format!("{name}: {side} {site}")));
                }
                // What nagz names as unchecked there, clippy finds.
                for kind in ["levels", "force-warn"] {
                    let sites = host["unchecked"][kind][lint].as_array().into_iter().flatten().filter_map(Value::as_str);
                    out.extend(sites.map(|site| format!("{name}: unchecked {site}")));
                }
            }
        }
        // An entry that names no lint is of every one that has its findings in code.
        let in_code = !world.of_the_manifest.iter().any(|l| l == lint);
        let known = world.known.iter().filter(|(_, lints)| if lints.is_empty() { in_code } else { lints.iter().any(|l| l == lint) });
        out.extend(known.map(|(tag, _)| format!("known: {tag}")));
        out.extend((!gap.is_empty()).then(|| "gap".to_string()));
        out.sort();
        out.dedup();
        out
    }

    /// What `lint` lacks to be proven.
    fn judge(lint: &str, gap: &str, evidence: &Evidence, world: &World) -> Vec<String> {
        let mut out = Vec::new();
        if evidence.toolchain != world.toolchain {
            out.push(format!("it was compared with the clippy of {}, and the repository's is {}", evidence.toolchain, world.toolchain));
        }
        if evidence.date.is_empty() || evidence.command.is_empty() {
            out.push("the comparison on crates.io has no date or no command".into());
        }
        if evidence.crates < CRATES || evidence.both == 0 {
            out.push(format!("{} findings of both on {} crates: it takes one or more, on {CRATES} crates", evidence.both, evidence.crates));
        }
        let fixture = &world.fixtures[lint];
        if fixture["both"].as_u64().unwrap_or(0) == 0 || fixture["nagz_only"] != 0 || fixture["clippy_only"] != 0 {
            out.push(format!("scoreboard/fixtures.json has it at {fixture}"));
        }
        for (name, record) in &world.corpora {
            let hosts: Vec<&Value> = record["hosts"].as_object().into_iter().flat_map(serde_json::Map::values).collect();
            let has = |host: &&Value| host["lints"].as_array().is_some_and(|l| l.iter().any(|l| l == lint));
            if hosts.is_empty() || !hosts.iter().all(has) {
                out.push(format!("scoreboard/{name}.json was made without it"));
            }
        }
        if !world.generated.iter().any(|l| l == lint) {
            out.push("the property tests' crates have no finding of it (`GENERATED` in tests/props/model.rs)".into());
        }
        let found = differences(lint, gap, evidence, world);
        for difference in &found {
            if !evidence.explained.iter().any(|e| e.at.contains(difference)) {
                out.push(format!("nothing explains the difference `{difference}`"));
            }
        }
        for e in &evidence.explained {
            out.extend(e.at.iter().filter(|at| !found.contains(at)).map(|at| format!("`{at}` is explained and no longer a difference")));
            if e.at.is_empty() || e.why.is_empty() {
                out.push("an explanation says not of what, or not why".into());
            }
            if e.repro.is_empty() || !Path::new(env!("CARGO_MANIFEST_DIR")).join(&e.repro).is_file() {
                out.push(format!("the repro `{}` is no file", e.repro));
            }
            if e.test.is_empty() || !world.tests.contains(&format!("fn {}()", e.test)) {
                out.push(format!("there is no test `{}`", e.test));
            }
            let url = e.upstream.starts_with("https://github.com/rust-lang/");
            if !url && e.upstream.strip_prefix("none: ").is_none_or(str::is_empty) {
                out.push(format!("`{}` is no issue at rust-lang's, nor `none: ` and why", e.upstream));
            }
        }
        out
    }

    #[test]
    fn a_proven_lint_has_its_evidence_and_no_difference() {
        let record: BTreeMap<String, Evidence> = toml::from_str(&read("scoreboard/proven.toml")).expect("scoreboard/proven.toml");
        let world = world();
        let mut wrong = Vec::new();
        for &lint in PROVEN {
            match record.get(lint.name()) {
                Some(evidence) => {
                    wrong.extend(judge(lint.name(), lint.gap(), evidence, &world).iter().map(|why| format!("{}: {why}", lint.name())));
                }
                None => wrong.push(format!("{}: scoreboard/proven.toml has nothing of it", lint.name())),
            }
        }
        let stray = record.keys().filter(|name| !PROVEN.iter().any(|l| l.name() == *name));
        wrong.extend(stray.map(|name| format!("{name}: scoreboard/proven.toml has it, and `PROVEN` in src/proven.rs doesn't")));
        assert!(wrong.is_empty(), "take the lint out of `PROVEN` (it is in preview then), or settle this:\n{}", wrong.join("\n"));
        assert!(PROVEN.is_sorted() && PROVEN.windows(2).all(|two| two[0] != two[1]), "`PROVEN` is sorted, each lint once");
    }

    /// What keeps each lint in preview, by what this repository knows of it: `cargo test --lib keeps_each_lint -- --ignored --nocapture`.
    /// The comparison on crates.io isn't here, as only a proven lint's is kept.
    #[test]
    #[ignore = "prints a table and checks nothing"]
    fn what_keeps_each_lint_in_preview() {
        let world = world();
        let mut by_reason: BTreeMap<String, Vec<(&str, usize)>> = BTreeMap::new();
        for &lint in Lint::ALL.iter().filter(|lint| !PROVEN.contains(lint)) {
            let reasons = reasons(lint, &world);
            for reason in &reasons {
                by_reason.entry(reason.clone()).or_default().push((lint.name(), reasons.len()));
            }
            println!("{}: {}", lint.name(), reasons.join("; "));
        }
        println!("\n| what is missing | lints | of them, with nothing else missing |\n|---|--:|--:|");
        for (reason, lints) in &by_reason {
            println!("| {reason} | {} | {} |", lints.len(), lints.iter().filter(|(_, n)| *n == 1).count());
        }
    }

    /// What keeps `lint` in preview, each kind once: none for one that lacks only the comparison on crates.io.
    fn reasons(lint: Lint, world: &World) -> Vec<String> {
        // The evidence that it would bring.
        let evidence = Evidence {
            toolchain: world.toolchain.clone(),
            date: "-".into(),
            command: "-".into(),
            crates: CRATES,
            both: 1,
            ..Evidence::default()
        };
        let reasons: BTreeSet<String> = judge(lint.name(), lint.gap(), &evidence, world).iter().map(|why| kind(why)).collect();
        reasons.into_iter().collect()
    }

    const TABLE: [&str; 2] = ["<!-- lints by state: begin -->\n\n", "\n<!-- lints by state: end -->\n"];

    /// The README's table of the lints by their state: a line for each, so that two pull requests seldom meet in it.
    fn table() -> String {
        use std::fmt::Write as _;
        let world = world();
        let mut out = String::from("| lint | state | what keeps it in preview |\n|---|---|---|\n");
        let (proven, preview): (Vec<Lint>, Vec<Lint>) = Lint::ALL.iter().partition(|lint| PROVEN.contains(lint));
        for lint in proven {
            let _ = writeln!(out, "| `{}` | **proven** | |", lint.name());
        }
        for lint in preview {
            let reasons = reasons(lint, &world);
            let why = if reasons.is_empty() { "not compared on crates.io".to_string() } else { reasons.join("; ") };
            let _ = writeln!(out, "| `{}` | preview | {why} |", lint.name());
        }
        out
    }

    /// The README sorts every ported lint into the two states, and says of each in preview why.
    #[test]
    fn the_readme_has_each_lint_with_its_state() {
        let readme = read("README.md");
        let there = within(&readme, TABLE[0], TABLE[1]);
        let differs = there.lines().zip(table().lines()).find(|(a, b)| a != b).map(|(a, b)| format!("{a}\n{b}"));
        assert!(there == table(), "run `cargo test --lib write_the_readmes_table -- --ignored`; the first line that differs: {differs:?}");
    }

    #[test]
    #[ignore = "writes the README"]
    fn write_the_readmes_table() {
        let readme = read("README.md");
        let (before, rest) = readme.split_once(TABLE[0]).expect("where the table begins");
        let (_, after) = rest.split_once(TABLE[1]).expect("where the table ends");
        let new = [before, TABLE[0], &table(), TABLE[1], after].concat();
        std::fs::write(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md"), new).expect("the README is written");
    }

    /// The kind of thing that `why`, a line of [`judge`], says is missing.
    fn kind(why: &str) -> String {
        match why.split_once("nothing explains the difference `").map(|(_, what)| what.trim_end_matches('`')) {
            Some(what) if what == "gap" || what.starts_with("known: ") => what.to_string(),
            Some(_) => "a difference on a corpus".into(),
            None if why.starts_with("scoreboard/fixtures.json") => "a difference in the fixtures".into(),
            None if why.starts_with("scoreboard/") => "a corpus compared without it".into(),
            None if why.contains("GENERATED") => "nothing generated".into(),
            None => why.to_string(),
        }
    }

    type Break = fn(&mut Evidence, &mut World);

    /// A lint with all of it, and the world it is proven in.
    fn sound() -> (Evidence, World) {
        let evidence = Evidence {
            toolchain: "1.100.1".into(),
            date: "2026-12-23".into(),
            command: "scripts/registry.py compare DIR x".into(),
            crates: 200,
            both: 1,
            ..Evidence::default()
        };
        let corpus = serde_json::json!({"hosts": {"h": {"lints": ["clippy::x"], "levels": {}, "force-warn": {}}}});
        let world = World {
            toolchain: "1.100.1".into(),
            fixtures: serde_json::json!({"clippy::x": {"both": 3, "nagz_only": 0, "clippy_only": 0}}),
            corpora: BTreeMap::from([("mek".to_string(), corpus)]),
            of_the_manifest: vec!["clippy::z".into()],
            known: vec![("other".into(), vec!["clippy::y".into()])],
            generated: vec!["clippy::x".into()],
            tests: "fn it_is_right() {}".into(),
        };
        (evidence, world)
    }

    #[test]
    fn each_part_of_the_evidence_is_needed() {
        let (evidence, world) = sound();
        assert_eq!(judge("clippy::x", "", &evidence, &world), [] as [String; 0]);
        let breaks: [(&str, Break); 12] = [
            ("another clippy", |e, _| e.toolchain = "1.99.0".into()),
            ("no command", |e, _| e.command.clear()),
            ("too few crates", |e, _| e.crates = 199),
            ("no finding on them", |e, _| e.both = 0),
            ("a difference on them", |e, _| e.differences.push("serde: nagz_only src/a.rs:1".into())),
            ("a fixture that differs", |_, w| w.fixtures["clippy::x"]["clippy_only"] = 1.into()),
            ("no fixture", |_, w| w.fixtures = serde_json::json!({})),
            ("a corpus that never saw it", |_, w| w.corpora.get_mut("mek").unwrap()["hosts"]["h"]["lints"] = serde_json::json!([])),
            ("a corpus that differs", |_, w| {
                w.corpora.get_mut("mek").unwrap()["hosts"]["h"]["force-warn"]["clippy::x"] =
                    serde_json::json!({"both": 1, "nagz_only": ["a.rs:1"], "clippy_only": []});
            }),
            ("a corpus with a site that isn't checked", |_, w| {
                w.corpora.get_mut("mek").unwrap()["hosts"]["h"]["unchecked"] =
                    serde_json::json!({"levels": {}, "force-warn": {"clippy::x": ["a.rs:1"]}});
            }),
            ("a known difference of every lint", |_, w| w.known.push(("cfg-off".into(), vec![]))),
            ("nothing generated", |_, w| w.generated.clear()),
        ];
        for (what, broken) in breaks {
            let (mut evidence, mut world) = sound();
            broken(&mut evidence, &mut world);
            assert_eq!(judge("clippy::x", "", &evidence, &world).len(), 1, "{what}");
        }
        assert_eq!(judge("clippy::x", "misses a macro's", &evidence, &world), ["nothing explains the difference `gap`"]);
    }

    /// The lints of a manifest are those that a fixture that is one has marks of: code's would lose the differences of every lint as a blocker there.
    #[test]
    fn the_lints_of_a_manifest_are_the_ones_that_its_fixtures_mark() {
        let seeded = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/seeded");
        let files = std::fs::read_dir(seeded).expect("the fixtures").map(|f| f.expect("a fixture").path());
        let manifests =
            files.filter(|f| f.to_string_lossy().ends_with(".toml.txt")).map(|f| std::fs::read_to_string(f).expect("a fixture"));
        let marked: BTreeSet<String> = manifests
            .flat_map(|text| text.lines().filter_map(|l| Some(l.split_once("#~ ")?.1.trim().to_string())).collect::<Vec<_>>())
            .collect();
        assert!(!marked.is_empty());
        assert_eq!(world().of_the_manifest.into_iter().collect::<BTreeSet<_>>(), marked);
    }

    /// An entry for any lint is about code, so not about one whose findings are in a manifest; an entry that names that one is.
    #[test]
    fn a_manifests_lint_has_only_the_known_differences_that_name_it() {
        let (evidence, mut world) = sound();
        world.of_the_manifest = vec!["clippy::x".into()];
        world.known.push(("cfg-off".into(), vec![]));
        assert_eq!(judge("clippy::x", "", &evidence, &world), [] as [String; 0]);
        world.known.push(("ties".into(), vec!["clippy::x".into()]));
        assert_eq!(judge("clippy::x", "", &evidence, &world), ["nothing explains the difference `known: ties`"]);
    }

    #[test]
    fn a_difference_can_be_explained_and_every_part_of_that_is_needed() {
        let (mut evidence, mut world) = sound();
        world.known.push(("cfg-off".into(), vec![]));
        evidence.explained.push(Explained {
            at: vec!["known: cfg-off".into()],
            repro: "Cargo.toml".into(),
            why: "another target has the code".into(),
            test: "it_is_right".into(),
            upstream: "none: clippy sees one target by design".into(),
        });
        assert_eq!(judge("clippy::x", "", &evidence, &world), [] as [String; 0]);
        let breaks: [fn(&mut Explained); 5] = [
            |e| e.at.push("known: gone".into()),
            |e| e.repro = "fixtures/none.rs.txt".into(),
            |e| e.why.clear(),
            |e| e.test = "it_is_wrong".into(),
            |e| e.upstream = "none: ".into(),
        ];
        for (i, broken) in breaks.into_iter().enumerate() {
            let mut evidence = evidence.clone();
            broken(&mut evidence.explained[0]);
            assert_eq!(judge("clippy::x", "", &evidence, &world).len(), 1, "break {i}");
        }
    }

    /// The check reads the property tests' text: what it finds there must be what is there.
    #[test]
    fn the_known_differences_are_read() {
        let known = world().known;
        let of = |tag: &str| known.iter().find(|(t, _)| t == tag).map(|(_, lints)| lints.as_slice());
        assert_eq!(known.len(), read("tests/props/vs_clippy.rs").matches("Known {\n        tag:").count(), "each is on lines of its own");
        assert_eq!(of("return:in-closure"), Some(&["clippy::needless_return".to_string()][..]));
        assert_eq!(of("cfg-off"), None);
    }
}
