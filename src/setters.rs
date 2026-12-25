//! What sets a name in a `cfg`, or turns a feature on, beside the manifests of the tree: cargo's configuration and the environment.
//! [`crate::builds::enabled`] adds the build scripts and the manifests to it.
//!
//! What is found here is written as [`Features`] has it. Cargo takes the flags of one place alone, and this takes those of all: a
//! name that may be set is one that isn't known to be off, and saying so for nothing only has nagz check more.

use crate::builds::Features;
use crate::cfg::{ANY_NAME, asked_for, built_for, is_read, of_cfg};
use crate::conf;
use std::path::Path;
use toml::{Table, Value};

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

/// The names that rustc's `flags` set.
fn by_flags<'a>(mut flags: impl Iterator<Item = &'a str>, out: &mut Features) {
    while let Some(flag) = flags.next() {
        // What a `-C` of the kind changes in the names that rustc sets itself.
        let of_codegen = [("target-cpu", "target_feature"), ("target-feature", "target_feature"), ("panic", "panic")];
        let of_codegen = of_codegen.into_iter().chain([("debug-assertions", "debug_assertions"), ("overflow-checks", "overflow_checks")]);
        out.extend(of_codegen.filter(|(option, _)| flag.trim_start_matches("-C").starts_with(option)).map(|(_, name)| of_cfg(name)));
        if flag == "--cfg" {
            out.extend(flags.next().map(name));
        } else if let Some(cfg) = flag.strip_prefix("--cfg=") {
            out.insert(name(cfg));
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
            _ => {}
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
            ("RUSTFLAGS", "--check-cfg cfg(has_x)", ""),
            ("RUSTC_WRAPPER", "/usr/bin/sccache", ""),
            ("RUSTC_WRAPPER", "./wrap.sh", "cfg:*"),
            ("CARGO_RESOLVER_FEATURE_UNIFICATION", "package", "cfg:asked=*"),
            ("RUSTFLAGS", "-Ctarget-cpu=native -C debug-assertions", "cfg:debug_assertions cfg:target_feature"),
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
            ("include = [\"more.toml\"]\n", "cfg:* cfg:asked=* cfg:target=?"),
            ("[", "cfg:* cfg:asked=* cfg:target=?"),
        ] {
            assert_eq!(of(text), want, "{text}");
        }
    }
}
