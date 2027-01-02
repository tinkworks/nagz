//! What sets a name in a `cfg`, or turns a feature on, beside the manifests of the tree: cargo's configuration and the environment.
//! [`crate::builds::enabled`] adds the build scripts and the manifests to it.
//!
//! What is found here is written as [`Features`] has it. Cargo takes the flags of one place alone, and this takes those of all: a
//! name that may be set is one that isn't known to be off, and saying so for nothing only has nagz check more.

use crate::builds::Features;
use crate::cfg::{ANY_NAME, DEBUG_ASSERTIONS, NO_DEBUG_ASSERTIONS, PANIC_OF_PROFILE, asked_for, built_for, is_read, of_cfg};
use crate::check_cfg::by_flag;
use crate::conf;
use std::collections::BTreeSet;
use std::path::Path;
use toml::{Table, Value};

/// Begins what a profile says of a name in a `cfg`, or of the profile that it inherits: `cfg:profile=DEV:debug-assertions=false`. The
/// profile's name is as a variable of the environment has it.
const PROFILE: &str = "cfg:profile=";

/// What of a profile decides a `cfg`, and which one it inherits.
const OF_A_PROFILE: &[&str] = &["debug-assertions", "inherits", "overflow-checks", "panic"];

/// The programs that cargo may run rustc through and that hand on its arguments as they are.
const CACHES: &[&str] = &["cachepot", "ccache", "sccache"];

/// The name that `--cfg` sets with `cfg`: `has_x`, `x="1"` or `feature="x"`. One that can't be read may be any.
fn name(cfg: &str) -> String {
    if !is_read(cfg.split('=').next().unwrap_or(cfg).trim()) {
        return ANY_NAME.to_string();
    }
    let (name, value) = cfg.split_once('=').map_or((cfg, None), |(name, value)| (name, Some(value.trim())));
    let name = name.trim();
    let name = name.strip_prefix("r#").unwrap_or(name);
    match value {
        Some(value) if name == "feature" => {
            let plain = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).filter(|v| !v.contains(['"', '\\']));
            asked_for(plain.unwrap_or("*"))
        }
        _ => of_cfg(name),
    }
}

/// `flag` without the `-C` that may be before a codegen option.
fn option_of(flag: &str) -> &str {
    flag.trim_start_matches("--codegen=").trim_start_matches("-C")
}

/// The names that rustc's `flags` set.
fn by_flags<'a>(mut flags: impl Iterator<Item = &'a str>, out: &mut Features) {
    while let Some(flag) = flags.next() {
        // rustc has `debug_assertions` in a build that isn't optimized, and cargo names neither where they go together.
        if flag == "-O" || option_of(flag).starts_with("opt-level") {
            out.insert(of_cfg("debug_assertions"));
        }
        // What a `-C` of the kind changes in the names that rustc sets itself.
        let of_codegen = [("target-cpu", "target_feature"), ("target-feature", "target_feature"), ("panic", "panic")];
        let of_codegen = of_codegen.into_iter().chain([("debug-assertions", "debug_assertions"), ("overflow-checks", "overflow_checks")]);
        out.extend(of_codegen.filter(|(option, _)| option_of(flag).starts_with(option)).map(|(_, name)| of_cfg(name)));
        if flag == "--cfg" {
            out.extend(flags.next().map(name));
        } else if let Some(cfg) = flag.strip_prefix("--cfg=") {
            out.insert(name(cfg));
        } else if flag == "--check-cfg" {
            out.extend(flags.next().map(by_flag));
        } else if let Some(spec) = flag.strip_prefix("--check-cfg=") {
            out.insert(by_flag(spec));
        } else if flag.starts_with('@') || flag.trim_start().starts_with("--cfg") {
            // A file of flags, or a form of the flag that isn't known here.
            out.insert(ANY_NAME.to_string());
        }
    }
}

/// The names that `program`, which cargo runs rustc through, may set.
fn by_wrapper(program: &str, out: &mut Features) {
    let name = Path::new(program).file_stem().unwrap_or_default().to_string_lossy();
    if !program.is_empty() && !CACHES.contains(&&*name) {
        out.insert(ANY_NAME.to_string());
    }
}

/// How cargo joins what the packages of a run ask of one: over the packages it was told, as `--workspace` is, unless this says
/// otherwise.
fn by_unification(how: &str, out: &mut Features) {
    if !matches!(how, "selected" | "workspace") {
        out.insert(asked_for("*"));
    }
}

/// What `build.target` in the configuration `doc` names: one target, or a list.
pub(crate) fn build_targets(doc: &Table) -> &[Value] {
    let target = doc.get("build").and_then(|build| build.get("target"));
    target.map_or(&[], |t| t.as_array().map_or(std::slice::from_ref(t), Vec::as_slice))
}

/// What the text of one of cargo's configurations sets; `None` for one that can't be read.
pub(crate) fn by_configuration(text: Option<&str>, out: &mut Features) {
    let doc = text.and_then(|text| text.parse::<Table>().ok()).filter(|doc| !doc.contains_key("include"));
    let Some(doc) = doc else {
        // It says what can't be seen here.
        out.extend([ANY_NAME.to_string(), built_for("?"), asked_for("*")]);
        return;
    };
    by_table(&doc, out);
    out.extend(doc.get("profile").and_then(Value::as_table).into_iter().flat_map(by_profiles));
    // `host-tuple` is this machine's.
    out.extend(build_targets(&doc).iter().map(|t| t.as_str().unwrap_or("?")).filter(|t| *t != "host-tuple").map(built_for));
    let text = |table: &str, key: &str| doc.get(table).and_then(|t| t.get(key)).and_then(Value::as_str);
    by_wrapper(text("build", "rustc-wrapper").unwrap_or_default(), out);
    if let Some(how) = text("resolver", "feature-unification") {
        by_unification(how, out);
    }
    // Another package may take the place of one that a dependency names, and ask for more of it.
    if doc.contains_key("patch") || doc.contains_key("paths") {
        out.insert(asked_for("*"));
    }
}

/// Whether `name`, one of a package's features, is what a profile says ([`by_profiles`]).
pub(crate) fn is_of_a_profile(name: &str) -> bool {
    name.starts_with(PROFILE)
}

/// The name of a profile as a variable of the environment has it.
fn in_a_variable(profile: &str) -> String {
    profile.to_uppercase().replace('-', "_")
}

/// What the table `[profile]` says of [`OF_A_PROFILE`], in each profile, its `build-override` and its `package`s.
fn by_profiles(profiles: &Table) -> Features {
    let mut out = Features::new();
    for (name, profile) in profiles {
        let mut add = |of: &str, table: &Value| {
            for key in OF_A_PROFILE {
                let value = table.get(key).map(|v| v.as_bool().map_or_else(|| v.as_str().unwrap_or("?").to_string(), |on| on.to_string()));
                out.extend(value.map(|value| format!("{PROFILE}{}:{of}{key}={value}", in_a_variable(name))));
            }
        };
        add("", profile);
        if let Some(table) = profile.get("build-override") {
            add("build-override:", table);
        }
        for (spec, table) in profile.get("package").and_then(Value::as_table).into_iter().flatten() {
            add(&format!("package:{spec}:"), table);
        }
    }
    out
}

/// What the variable `key` of the environment says of a profile, as [`by_profiles`] has it. Cargo reads none for a `package`.
fn by_variable(key: &str, value: &str) -> Option<String> {
    let rest = key.strip_prefix("CARGO_PROFILE_")?;
    OF_A_PROFILE.iter().find_map(|of| {
        let name = rest.strip_suffix(&in_a_variable(of))?.strip_suffix('_')?;
        let (name, table) = name.strip_suffix("_BUILD_OVERRIDE").map_or((name, ""), |name| (name, "build-override:"));
        Some(format!("{PROFILE}{name}:{table}{of}={value}"))
    })
}

/// What `said`, by [`by_profiles`] and [`by_variable`], has for `key` in `profile`.
fn in_profile<'a>(said: &'a Features, profile: &str, key: &str) -> impl Iterator<Item = &'a str> {
    let start = format!("{PROFILE}{}:{key}=", in_a_variable(profile));
    said.iter().filter_map(move |name| name.strip_prefix(&start))
}

/// The packages of which `said` has `key` in `profile`, each as the profile names it, with the value.
fn in_packages<'a>(said: &'a Features, profile: &str, key: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let (start, end) = (format!("{PROFILE}{}:package:", in_a_variable(profile)), format!(":{key}="));
    said.iter().filter_map(move |name| name.strip_prefix(&start)?.rsplit_once(&end))
}

/// Whether the package id specification `spec`, as a profile has it, is of a package named `package`, in some version: `name`,
/// `name@1.2`, `name:1.2`, `url#name@1.2`, or `url` and `url#1.2`, which name it by the end of the path. `*` is of no member.
fn is_named(spec: &str, package: &str) -> bool {
    let (url, name) = match spec.split_once('#') {
        Some((url, name)) => (url, Some(name).filter(|name| !name.starts_with(|c: char| c.is_ascii_digit()))),
        None if spec.contains("://") => (spec, None),
        None => ("", Some(spec)),
    };
    let last = || url.split('?').next().unwrap_or(url).trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    name.map_or_else(last, |name| name.split(['@', ':']).next().unwrap_or(name)) == package
}

/// What decides `debug_assertions` beside the names that [`Assertions::of`] adds for every package.
pub(crate) struct Assertions {
    /// A profile may say otherwise for what is built for this machine: its `build-override`.
    pub(crate) host_differs: bool,
    /// The packages for which one may, as it names them.
    differ: Vec<String>,
}

impl Assertions {
    /// What `profile` says, where `profiles` is the table in the root's manifest and `names` has what cargo's configuration and the
    /// environment set. Takes out of `names` what these say of a profile, and adds [`NO_DEBUG_ASSERTIONS`] or [`DEBUG_ASSERTIONS`], and
    /// the names of which it isn't known what the profile, a flag or a wrapper makes of them. `None` when there is no such profile.
    pub(crate) fn of(profiles: Option<&Table>, profile: &str, names: &mut Features) -> Option<Assertions> {
        // Cargo's configuration and the environment go before the manifest.
        let outside: Features = names.iter().filter(|name| is_of_a_profile(name)).cloned().collect();
        names.retain(|name| !is_of_a_profile(name));
        let mut name = profile;
        let (mut debug, mut seen, mut chain) = (None, BTreeSet::new(), Vec::new());
        // Whether they have a profile inherit another than the manifest does.
        let mut inherits_other = false;
        let has_debug = loop {
            let table = profiles.and_then(|p| p.get(name));
            debug = debug.or_else(|| table?.get("debug-assertions")?.as_bool());
            for (key, may_be) in [("overflow-checks", of_cfg("overflow_checks")), ("panic", PANIC_OF_PROFILE.to_string())] {
                if table.is_some_and(|t| t.get(key).is_some()) || in_profile(&outside, name, key).next().is_some() {
                    names.insert(may_be);
                }
            }
            let inherits = table.and_then(|t| t.get("inherits")).and_then(Value::as_str);
            inherits_other |= in_profile(&outside, name, "inherits").any(|other| Some(other) != inherits);
            chain.push(name);
            name = match (name, inherits) {
                ("dev", _) => break debug.unwrap_or(true),
                ("release", _) => break debug.unwrap_or(false),
                (_, Some(from)) if seen.insert(name) => from,
                ("test", _) => "dev",
                ("bench", _) => "release",
                _ => return None,
            };
        };
        names.insert(if has_debug { DEBUG_ASSERTIONS } else { NO_DEBUG_ASSERTIONS }.to_string());
        if let Some(profiles) = profiles {
            by_table(profiles, names);
        }
        // Where all that say something of it say the same, it doesn't matter which one cargo takes.
        let differs = |value: &str| value != if has_debug { "true" } else { "false" };
        let key = "debug-assertions";
        if inherits_other || chain.iter().any(|name| in_profile(&outside, name, key).any(differs)) {
            names.insert(of_cfg("debug_assertions"));
        }
        names.extend(inherits_other.then(|| PANIC_OF_PROFILE.to_string()));
        // A wrapper, a file of flags or a configuration that isn't read may set these too.
        if names.contains(ANY_NAME) {
            names.extend(["debug_assertions", "overflow_checks", "panic", "target_feature"].map(of_cfg));
        }
        let said: Features = profiles.map(by_profiles).into_iter().flatten().chain(outside).collect();
        let host_differs = chain.iter().any(|name| in_profile(&said, name, "build-override:debug-assertions").any(differs));
        let of_packages = chain.iter().flat_map(|name| in_packages(&said, name, key));
        let differ = of_packages.filter(|(_, value)| differs(value)).map(|(spec, _)| spec.to_string()).collect();
        Some(Assertions { host_differs, differ })
    }

    /// Whether a profile may say otherwise for the package `name` alone, or for all that are no `member` of the workspace.
    pub(crate) fn differ_in(&self, name: &str, member: bool) -> bool {
        self.differ.iter().any(|spec| is_named(spec, name) || (spec == "*" && !member))
    }
}

/// The names that the `rustflags` in `table` set, for any target, and the `rustc-cfg` that stands in for a build script.
pub(crate) fn by_table(table: &Table, out: &mut Features) {
    for (key, value) in table {
        let texts: Vec<&str> = match value {
            Value::Table(inner) => {
                by_table(inner, out);
                continue;
            }
            Value::String(text) => vec![text],
            Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
            _ => continue,
        };
        if key == "rustc-cfg" {
            out.extend(texts.into_iter().map(name));
        } else if key == "rustflags" {
            // Cargo splits a text, and hands on each item of a list as it is.
            if value.is_array() {
                by_flags(texts.into_iter(), out);
            } else {
                by_flags(texts.into_iter().flat_map(str::split_whitespace), out);
            }
        }
    }
}

/// What the variables `vars` of the environment set, and the configuration in the directory `home` of cargo's own.
pub(crate) fn by_environment(vars: impl Iterator<Item = (String, String)>, home: Option<&Path>) -> Features {
    let mut out = Features::new();
    for (key, value) in vars {
        match key.as_str() {
            "CARGO_ENCODED_RUSTFLAGS" => by_flags(value.split('\x1f'), &mut out),
            "RUSTFLAGS" | "CARGO_BUILD_RUSTFLAGS" => by_flags(value.split_whitespace(), &mut out),
            "RUSTC_WRAPPER" | "CARGO_BUILD_RUSTC_WRAPPER" => by_wrapper(&value, &mut out),
            "CARGO_RESOLVER_FEATURE_UNIFICATION" => by_unification(&value, &mut out),
            key if key.starts_with("CARGO_TARGET_") && key.ends_with("_RUSTFLAGS") => by_flags(value.split_whitespace(), &mut out),
            key => out.extend(by_variable(key, &value)),
        }
    }
    for path in home.into_iter().flat_map(|home| ["config.toml", "config"].map(|name| home.join(name))) {
        if conf::on_disk(&path) {
            by_configuration(conf::disk_text(&path).as_deref(), &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_wherever_the_environment_sets_it() {
        let of = |key: &str, value: &str| {
            let found = by_environment([(key.to_string(), value.to_string())].into_iter(), None);
            found.into_iter().collect::<Vec<_>>().join(" ")
        };
        for (key, value, want) in [
            ("RUSTFLAGS", "-Dwarnings --cfg has_x --cfg=y=\"1\"", "cfg:has_x cfg:y"),
            ("RUSTFLAGS", "--cfg feature=\"x\"", "cfg:asked=x"),
            ("RUSTFLAGS", "--cfg feature=r\"x\"", "cfg:asked=*"),
            ("RUSTFLAGS", "@flags", "cfg:*"),
            ("CARGO_ENCODED_RUSTFLAGS", "--cfg\x1ffeature = \"x\"", "cfg:asked=x"),
            ("CARGO_BUILD_RUSTFLAGS", "--cfg loom", "cfg:loom"),
            ("CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS", "--cfg loom", "cfg:loom"),
            ("CARGO_ENCODED_RUSTFLAGS", "--cfg= has_y \x1f--cfg=feature = \"x\"", "cfg:asked=x cfg:has_y"),
            ("CARGO_ENCODED_RUSTFLAGS", "--cfg has_x", "cfg:*"),
            ("RUSTFLAGS", "--cfg /**/has_x", "cfg:*"),
            ("RUSTFLAGS", "--check-cfg cfg(has_x) --check-cfg=cfg(y)", "cfg:check=cfg(has_x) cfg:check=cfg(y)"),
            ("RUSTC_WRAPPER", "/usr/bin/sccache", ""),
            ("RUSTC_WRAPPER", "./wrap.sh", "cfg:*"),
            ("CARGO_RESOLVER_FEATURE_UNIFICATION", "package", "cfg:asked=*"),
            ("RUSTFLAGS", "-Ctarget-cpu=native -C debug-assertions", "cfg:debug_assertions cfg:target_feature"),
            ("RUSTFLAGS", "-O", "cfg:debug_assertions"),
            ("RUSTFLAGS", "-C opt-level=0 --codegen=panic=abort", "cfg:debug_assertions cfg:panic"),
            ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false", "cfg:profile=DEV:debug-assertions=false"),
            ("CARGO_PROFILE_MY_CI_BUILD_OVERRIDE_DEBUG_ASSERTIONS", "true", "cfg:profile=MY_CI:build-override:debug-assertions=true"),
            ("CARGO_PROFILE_DEV_PANIC", "abort", "cfg:profile=DEV:panic=abort"),
            ("CARGO_PROFILE_DEV_OPT_LEVEL", "3", ""),
            ("RUSTFLAGS", "-Clink-arg=-Wl,-z,now", ""),
            ("OTHER", "--cfg loom", ""),
        ] {
            assert_eq!(of(key, value), want, "{key}={value}");
        }
    }

    #[test]
    fn a_configuration_says_what_it_sets_or_that_it_can_t_be_told() {
        let of = |text: &str| {
            let mut out = Features::new();
            by_configuration(Some(text), &mut out);
            out.into_iter().collect::<Vec<_>>().join(" ")
        };
        for (text, want) in [
            ("[build]\nrustflags = [\"--cfg\", \"loom\"]\n", "cfg:loom"),
            ("[target.'cfg(unix)']\nrustflags = \"--cfg feature=\\\"x\\\"\"\n", "cfg:asked=x"),
            ("[target.x.native]\nrustc-cfg = [\"docsrs\", \"feature=\\\"x\\\"\"]\n", "cfg:asked=x cfg:docsrs"),
            // The items of a list are whole arguments.
            ("[build]\nrustflags = [\"--cfg\", 'feature = \"x\"']\n", "cfg:asked=x"),
            ("[build]\nrustflags = ['--cfg=feature = \"x\"', \"--cfg= has_y\"]\n", "cfg:asked=x cfg:has_y"),
            ("[build]\nrustflags = \"--cfg=has_x --cfg has_y\"\n", "cfg:has_x cfg:has_y"),
            ("[build]\nrustc-wrapper = \"wrap\"\n", "cfg:*"),
            ("[build]\nrustc-wrapper = \"sccache\"\njobs = 2\n", ""),
            ("[patch.crates-io]\na = { path = \"a\" }\n", "cfg:asked=*"),
            ("[build]\ntarget = [\"host-tuple\", \"wasm32-unknown-unknown\"]\n", "cfg:target=wasm32-unknown-unknown"),
            (
                "[profile.dev]\npanic = \"abort\"\nopt-level = 1\n[profile.my-ci.package.\"a@1.0\"]\ndebug-assertions = false\n",
                "cfg:profile=DEV:panic=abort cfg:profile=MY_CI:package:a@1.0:debug-assertions=false",
            ),
            ("include = [\"more.toml\"]\n", "cfg:* cfg:asked=* cfg:target=?"),
            ("[", "cfg:* cfg:asked=* cfg:target=?"),
        ] {
            assert_eq!(of(text), want, "{text}");
        }
    }
}
