//! Whether `cfg(debug_assertions)` holds. rustdoc has it on whatever the profile and the flags say: cargo gives it neither.
//! A crate another one depends on was built by rustc, with cargo's `dev` profile and `RUSTFLAGS`.

use toml::{Table, Value};

/// What `RUSTFLAGS` makes of `debug_assertions`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ByFlags {
    #[default]
    Unsaid,
    /// `-C debug-assertions`, which comes after the profile's.
    Set(bool),
    /// `-O`: off, unless cargo says on, as it does for a profile that optimizes.
    Optimized,
}

impl ByFlags {
    /// `on`: what rustc says with `flags`.
    pub(super) fn of(flags: &[String], on: bool) -> ByFlags {
        if flags.iter().any(|f| f.contains("debug-assertions") || f.contains("debug_assertions")) {
            ByFlags::Set(on)
        } else if on {
            ByFlags::Unsaid
        } else {
            ByFlags::Optimized
        }
    }
}

/// Where the `dev` profile is set, but for the workspace's manifest.
#[derive(Default)]
pub(super) struct Profile {
    /// Cargo's configuration files, the one that counts most last.
    pub(super) config: Vec<Table>,
    /// `CARGO_PROFILE_DEV_DEBUG_ASSERTIONS` and `CARGO_PROFILE_DEV_OPT_LEVEL`.
    pub(super) assertions: Option<String>,
    pub(super) opt_level: Option<String>,
    pub(super) flags: ByFlags,
}

impl Profile {
    /// Whether rustc builds `package` with `debug_assertions`. `manifest`: the workspace's; `member`: the package is in it.
    pub(super) fn debug_assertions(&self, manifest: &Table, package: &str, member: bool) -> bool {
        let set = |key: &str, env: &Option<String>| {
            let dev: Vec<&Table> = self.config.iter().rev().chain([manifest]).filter_map(dev).collect();
            let packages = || dev.iter().filter_map(|d| d.get("package")?.as_table()).flatten();
            let own = packages().filter(|(spec, _)| names(spec, package)).find_map(|(_, p)| p.get(key));
            let all = || packages().filter(|(spec, _)| !member && *spec == "*").find_map(|(_, p)| p.get(key));
            let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            own.or_else(all).map(text).or_else(|| env.clone()).or_else(|| dev.iter().find_map(|d| d.get(key)).map(text))
        };
        let on = set("debug-assertions", &self.assertions).is_none_or(|v| v == "true");
        match self.flags {
            ByFlags::Set(on) => on,
            ByFlags::Unsaid => on,
            ByFlags::Optimized => on && set("opt-level", &self.opt_level).is_some_and(|v| v != "0"),
        }
    }
}

fn dev(file: &Table) -> Option<&Table> {
    file.get("profile")?.get("dev")?.as_table()
}

/// Whether a package id specification is of `package`: `name`, `name@1.2`, `name:1.2` or `url#name@1.2`.
fn names(spec: &str, package: &str) -> bool {
    let spec = spec.rsplit_once('#').map_or(spec, |(_, s)| s);
    spec.split(['@', ':']).next() == Some(package)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(manifest: &str, config: &[&str], env: Option<&str>, flags: ByFlags) -> [bool; 2] {
        let table = |t: &str| t.parse::<Table>().expect("TOML");
        let config = config.iter().map(|t| table(t)).collect();
        let profile = Profile { config, assertions: env.map(str::to_owned), opt_level: None, flags };
        [("own", true), ("other", false)].map(|(name, member)| profile.debug_assertions(&table(manifest), name, member))
    }

    #[test]
    fn the_nearest_setting_of_the_profile_decides() {
        let of = |manifest: &str, config: &[&str], env| on(manifest, config, env, ByFlags::Unsaid);
        let off = "profile.dev.debug-assertions = false";
        assert_eq!(of("", &[], None), [true, true]);
        assert_eq!(of("profile.dev.opt-level = 3\nprofile.release.debug-assertions = false", &[], None), [true, true]);
        assert_eq!(of(off, &[], None), [false, false]);
        assert_eq!(of(off, &["profile.dev.debug-assertions = true"], None), [true, true]);
        assert_eq!(of("", &[off, "profile.dev.debug-assertions = true"], None), [true, true]);
        assert_eq!(of("", &["profile.dev.debug-assertions = true"], Some("false")), [false, false]);
        assert_eq!(of("[profile.dev.package.\"*\"]\ndebug-assertions = false", &[], None), [true, false]);
        assert_eq!(of("[profile.dev.package.\"own@1.0\"]\ndebug-assertions = false", &[], Some("true")), [false, true]);
        let both = "[profile.dev.package.\"*\"]\ndebug-assertions = false\n[profile.dev.package.other]\ndebug-assertions = true";
        assert_eq!(of(both, &[], None), [true, true]);
    }

    #[test]
    fn rustflags_come_after_the_profile() {
        let flags = |f: &[&str], on| ByFlags::of(&f.iter().map(|&f| f.to_owned()).collect::<Vec<_>>(), on);
        let off = "profile.dev.debug-assertions = false";
        assert_eq!(on("", &[], None, flags(&["-Cdebug-assertions=off"], false)), [false, false]);
        assert_eq!(on(off, &[], None, flags(&["-C", "debug-assertions"], true)), [true, true]);
        assert_eq!(on(off, &[], None, flags(&["--cfg", "x"], true)), [false, false]);
        assert_eq!(on("", &[], None, flags(&["-O"], false)), [false, false]);
        assert_eq!(on("profile.dev.opt-level = 2", &[], None, flags(&["-O"], false)), [true, true]);
        assert_eq!(on("profile.dev.opt-level = 's'", &[], None, flags(&["-O"], false)), [true, true]);
    }
}
