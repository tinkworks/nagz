//! The levels that `RUSTFLAGS` gives clippy: cargo hands them to `clippy-driver` before the arguments after `--`, so they stack
//! after the manifest's `[lints]` and before the command line's own `-W`, `-A`, `-D` and `-F`.
//!
//! The flags come from `CARGO_ENCODED_RUSTFLAGS` (split at U+001F) when it is set, else `RUSTFLAGS` (split at white space), as
//! cargo takes them. `.cargo/config.toml`'s `rustflags` aren't read yet.

use crate::{Config, Level, Lint};

/// What `flags` say that nagz can act on, and the flags it can't act on.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Read {
    /// `-D`, `-W`, `-A` and `-F` of a lint or group nagz ports, in order.
    pub levels: Vec<(String, Level)>,
    /// `--force-warn` of a lint nagz ports.
    pub force_warn: Vec<Lint>,
    /// `--cap-lints` is given: it caps what clippy reports, and nagz doesn't.
    pub cap_lints: bool,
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

/// Reads the level flags among `flags`. A name that is no ported lint or group is left out, as in a manifest: rustc's own
/// lints are in `RUSTFLAGS` too.
#[must_use]
pub fn read(flags: &[String]) -> Read {
    let mut out = Read::default();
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
            "--cap-lints" => {
                out.cap_lints = true;
                value.or_else(|| flags.next());
            }
            "--force-warn" => {
                if let Some(lint) = value.or_else(|| flags.next()).and_then(Lint::from_name) {
                    out.force_warn.push(lint);
                }
            }
            _ => {
                if let Some(level) = level(name)
                    && let Some(lint) = value.or_else(|| flags.next())
                    && Config::knows(lint)
                {
                    out.levels.push((lint.to_owned(), level));
                }
            }
        }
    }
    out
}

impl Config {
    /// Takes the levels of `read` as `RUSTFLAGS` gives them: call it before the command line's own.
    pub fn apply_rustflags(&mut self, read: &Read) {
        for (name, level) in &read.levels {
            self.set_on_command_line(name, *level);
        }
        self.force_warn.extend(&read.force_warn);
    }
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
    fn what_nagz_doesnt_port_or_need_is_left_out() {
        let got = read(&flags(
            "-C opt-level=3 --cfg foo -D unused_variables -D clippy::no_such --cap-lints warn --force-warn clippy::unwrap_used",
        ));
        assert_eq!(got.levels.len(), 0);
        assert!(got.cap_lints);
        assert_eq!(got.force_warn.len(), 1);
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
