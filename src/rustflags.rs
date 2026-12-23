//! The levels that `RUSTFLAGS` gives clippy: cargo hands them to `clippy-driver` before the arguments after `--`, so they stack
//! after the manifest's `[lints]` and before the command line's own `-W`, `-A`, `-D` and `-F`. [`Config::rustflags`] has them.
//!
//! The flags come from `CARGO_ENCODED_RUSTFLAGS` (split at U+001F) when it is set, else `RUSTFLAGS` (split at white space), as
//! cargo takes them. `.cargo/config.toml`'s `rustflags` aren't read yet.

use crate::{Config, Level};

/// What `flags` say that nagz can act on, and what of clippy's it can't.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rustflags {
    /// `-D`, `-W`, `-A` and `-F` of a lint or group nagz ports, in order.
    pub levels: Vec<(String, Level)>,
    /// `--force-warn` of a lint nagz ports, or of a group with one.
    pub force_warn: Vec<String>,
    /// `--cap-lints`: no level counts above it, a manifest's or an attribute's neither.
    pub cap: Option<Level>,
    /// The lints and groups of clippy's that are named above allow and that nagz doesn't have.
    pub unported: Vec<String>,
    /// Why rustc refuses the flags.
    pub refused: Option<String>,
}

impl Rustflags {
    /// Whether they change no level.
    pub(crate) fn is_empty(&self) -> bool {
        self.levels.is_empty() && self.force_warn.is_empty() && self.cap.is_none()
    }
}

/// The flags in the environment, as cargo picks them: `None` when neither variable is set.
#[must_use]
pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Option<Vec<String>> {
    if let Some(encoded) = env("CARGO_ENCODED_RUSTFLAGS") {
        return Some(encoded.split('\x1f').filter(|f| !f.is_empty()).map(str::to_owned).collect());
    }
    env("RUSTFLAGS").map(|text| text.split_whitespace().map(str::to_owned).collect())
}

/// The level that a flag's name stands for.
fn level(flag: &str) -> Option<Level> {
    match flag {
        "-D" | "--deny" => Some(Level::Deny),
        "-W" | "--warn" => Some(Level::Warn),
        "-A" | "--allow" => Some(Level::Allow),
        "-F" | "--forbid" => Some(Level::Forbid),
        _ => None,
    }
}

/// Reads the level flags among `flags`. A name that is no ported lint or group gives no level, as in a manifest: rustc's own
/// lints are in `RUSTFLAGS` too.
#[must_use]
pub fn read(flags: &[String]) -> Rustflags {
    let mut out = Rustflags::default();
    let mut caps = Vec::new();
    let mut flags = flags.iter().map(String::as_str);
    while let Some(flag) = flags.next() {
        let (name, value) = match flag.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (flag, None),
        };
        // `-Dwarnings` is `-D warnings`.
        let (name, value) = match (value, name.get(..2)) {
            (None, Some(short @ ("-D" | "-W" | "-A" | "-F"))) if name.len() > 2 => (short, name.get(2..)),
            _ => (name, value),
        };
        match name {
            "--cap-lints" => match value.or_else(|| flags.next()) {
                Some(word) => match Level::parse(word) {
                    Some(cap) => caps.push(cap),
                    None => out.refused = Some(format!("--cap-lints {word}: rustc knows no such level")),
                },
                None => out.refused = Some("--cap-lints needs a level".into()),
            },
            "--force-warn" => match value.or_else(|| flags.next()) {
                Some("warnings") => out.refused = Some("--force-warn warnings: rustc takes it for no group".into()),
                Some(name) if Config::knows(name) => out.force_warn.push(name.to_owned()),
                Some(name) => out.unported.extend(of_clippy(name)),
                None => {}
            },
            _ => {
                if let Some(level) = level(name)
                    && let Some(lint) = value.or_else(|| flags.next())
                {
                    if Config::knows(lint) {
                        out.levels.push((lint.to_owned(), level));
                    } else if level > Level::Allow {
                        out.unported.extend(of_clippy(lint));
                    }
                }
            }
        }
    }
    // rustc takes the first; clippy runs none of its lints when any is `allow`.
    out.cap = if caps.contains(&Level::Allow) { Some(Level::Allow) } else { caps.first().copied() };
    out
}

/// `name` when it is a lint or a group of clippy's.
fn of_clippy(name: &str) -> Option<String> {
    name.starts_with("clippy::").then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{from_env, read};
    use crate::Level;

    fn flags(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn every_way_to_write_a_level_is_read() {
        let got = read(&flags("-D clippy::unwrap_used -Wclippy::pedantic --allow=clippy::dbg_macro --forbid clippy::todo -Dwarnings"));
        let names: Vec<_> = got.levels.iter().map(|(n, l)| (n.as_str(), *l)).collect();
        assert_eq!(
            names,
            [
                ("clippy::unwrap_used", Level::Deny),
                ("clippy::pedantic", Level::Warn),
                ("clippy::dbg_macro", Level::Allow),
                ("clippy::todo", Level::Forbid),
                ("warnings", Level::Deny),
            ]
        );
    }

    #[test]
    fn what_nagz_doesnt_port_is_left_out_and_said_of_clippys() {
        let got = read(&flags(
            "-C opt-level=3 --cfg foo -D unused_variables -D clippy::no_such -A clippy::nor_this --force-warn clippy::unwrap_used",
        ));
        assert_eq!(got.levels.len(), 0);
        assert_eq!(got.unported, ["clippy::no_such"]);
        assert_eq!(got.force_warn, ["clippy::unwrap_used"]);
        assert_eq!((got.cap, got.refused), (None, None));
    }

    /// clippy 1.100.1's answers (2026-12-23): of two caps the first holds, but any `allow` turns clippy off.
    #[test]
    fn a_cap_is_the_first_or_allow() {
        for (text, want) in [
            ("--cap-lints warn", Level::Warn),
            ("--cap-lints=warn --cap-lints=deny", Level::Warn),
            ("--cap-lints=deny --cap-lints=warn", Level::Deny),
            ("--cap-lints=warn --cap-lints=allow", Level::Allow),
        ] {
            assert_eq!(read(&flags(text)).cap, Some(want), "{text}");
        }
    }

    #[test]
    fn what_rustc_refuses_is_refused() {
        for text in ["--cap-lints=nope", "--cap-lints", "--force-warn warnings"] {
            assert!(read(&flags(text)).refused.is_some(), "{text}");
        }
    }

    #[test]
    fn the_encoded_variable_goes_first() {
        let env = |name: &str| match name {
            "CARGO_ENCODED_RUSTFLAGS" => Some("-D\x1fclippy::todo".to_owned()),
            "RUSTFLAGS" => Some("-A clippy::todo".to_owned()),
            _ => None,
        };
        assert_eq!(from_env(env), Some(vec!["-D".to_owned(), "clippy::todo".to_owned()]));
        assert_eq!(from_env(|_| None), None);
    }
}
