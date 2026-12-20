//! The level of a rustdoc lint at an item: `Cargo.toml`'s `[lints]` as cargo passes them, then `RUSTDOCFLAGS`, then the
//! attributes above the item, the innermost one first, as rustc reads them.

use super::Kind;
use crate::Level;
use ra_ap_cfg::{CfgExpr, CfgOptions};
use ra_ap_syntax::{AstNode, SyntaxNode, ast};

/// What sets a level: a lint, or the group `warnings`, which says what a `warn` becomes.
const WARNINGS: &str = "warnings";
/// The group with both lints.
const ALL: &str = "rustdoc::all";

impl Kind {
    /// The lint's names in an attribute or a flag: its own, the one it had before rustdoc lints had a prefix, its group.
    fn names(self) -> &'static [&'static str] {
        match self {
            Kind::Broken => &["rustdoc::broken_intra_doc_links", "broken_intra_doc_links", "intra_doc_link_resolution_failure", ALL],
            Kind::Private => &["rustdoc::private_intra_doc_links", "private_intra_doc_links", ALL],
        }
    }
}

fn level(word: &str) -> Option<Level> {
    match word {
        "allow" | "A" | "--allow" | "-A" => Some(Level::Allow),
        "warn" | "W" | "--warn" | "-W" => Some(Level::Warn),
        "deny" | "D" | "--deny" | "-D" => Some(Level::Deny),
        "forbid" | "F" | "--forbid" | "-F" => Some(Level::Forbid),
        _ => None,
    }
}

/// The levels a command line sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Flags {
    /// `(lint, level)`, in order.
    levels: Vec<(String, Level)>,
    /// `--force-warn`: a warning whatever else is said, an attribute or `--cap-lints`.
    forced: Vec<String>,
    /// `--cap-lints`: no level is above it.
    cap: Option<Level>,
}

impl Flags {
    /// A package's `[lints]`, or the workspace's when it asks for them, in the order cargo passes them.
    pub(super) fn from_manifest(manifest: &str, workspace: &str) -> Result<Flags, String> {
        let parse = |text: &str| text.parse::<toml::Table>().map_err(|e| e.to_string());
        let own = parse(manifest)?;
        let Some(lints) = own.get("lints") else { return Ok(Flags::default()) };
        let root;
        let lints = if lints.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
            root = parse(workspace)?;
            let Some(lints) = root.get("workspace").and_then(|w| w.get("lints")) else { return Ok(Flags::default()) };
            lints
        } else {
            lints
        };
        let mut entries = Vec::new();
        for (tool, prefix) in [("rust", ""), ("rustdoc", "rustdoc::")] {
            for (name, value) in lints.get(tool).and_then(toml::Value::as_table).into_iter().flatten() {
                let word = value.as_str().or_else(|| value.get("level")?.as_str()).unwrap_or("");
                let at = level(word).ok_or_else(|| format!("lint {tool}::{name}: level {word:?}"))?;
                let priority = value.get("priority").and_then(toml::Value::as_integer).unwrap_or(0);
                entries.push((priority, format!("{prefix}{name}"), at));
            }
        }
        // Cargo sorts by priority, then by name in reverse (`lints_to_rustflags`).
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        Ok(Flags { levels: entries.into_iter().map(|(_, name, at)| (name, at)).collect(), ..Flags::default() })
    }

    /// The level flags in rustdoc's arguments: `-D name`, `-Dname`, `--deny name`, `--deny=name`, and `--force-warn` and
    /// `--cap-lints` in the last two ways.
    pub(super) fn add_args(&mut self, args: &[String]) {
        let mut args = args.iter();
        let lints =
            |names: &str| -> Vec<String> { names.split(',').filter(|n| !n.is_empty()).map(|n| n.trim().replace('-', "_")).collect() };
        while let Some(arg) = args.next() {
            let (flag, value) = arg.split_once('=').map_or((arg.as_str(), None), |(f, v)| (f, Some(v)));
            if matches!(flag, "--force-warn" | "--cap-lints") {
                let value = value.or_else(|| args.next().map(String::as_str)).unwrap_or("");
                if flag == "--cap-lints" {
                    self.cap = level(value);
                } else {
                    self.forced.extend(lints(value));
                }
                continue;
            }
            let (at, names) = if let Some(at) = level(arg).filter(|_| arg.starts_with('-')) {
                (at, args.next().map(String::as_str))
            } else if let Some((flag, names)) = arg.split_once('=').filter(|(f, _)| f.starts_with("--")) {
                let Some(at) = level(flag) else { continue };
                (at, Some(names))
            } else if let Some((flag, names)) = arg.split_at_checked(2).filter(|(f, _)| f.starts_with('-')) {
                let Some(at) = level(flag) else { continue };
                (at, Some(names))
            } else {
                continue;
            };
            self.levels.extend(lints(names.unwrap_or("")).into_iter().map(|n| (n, at)));
        }
    }

    fn get(&self, names: &[&str]) -> Option<Level> {
        let mut found = None;
        for (name, at) in &self.levels {
            if names.contains(&name.as_str()) && found != Some(Level::Forbid) {
                found = Some(*at);
            }
        }
        found
    }
}

/// The level of `kind` at an item whose owners, innermost first, are `nodes`.
pub(super) fn level_at(kind: Kind, nodes: &[SyntaxNode], cfg: &CfgOptions, flags: &Flags) -> Level {
    if flags.forced.iter().any(|f| kind.names().contains(&f.as_str())) {
        return Level::Warn;
    }
    let find = |names: &[&str]| {
        let flag = flags.get(names);
        // rustc only warns (`forbidden_lint_groups`) about an attribute that lowers the `forbid` of a group.
        let by_name: Vec<&str> = names.iter().copied().filter(|n| ![ALL, WARNINGS].contains(n)).collect();
        if flags.get(&by_name) == Some(Level::Forbid) {
            return flag;
        }
        nodes.iter().find_map(|n| in_attributes(n, names, cfg)).or(flag)
    };
    let at = match find(kind.names()).unwrap_or(Level::Warn) {
        // `#![deny(warnings)]` and `-D warnings`: what every warn becomes.
        // With `-A warnings` rustc prints no warning, whatever an attribute says.
        Level::Warn => match find(&[WARNINGS]).unwrap_or(Level::Warn) {
            Level::Warn if flags.get(&[WARNINGS]) == Some(Level::Allow) => Level::Allow,
            at => at,
        },
        set => set,
    };
    flags.cap.map_or(at, |cap| at.min(cap))
}

/// The last level `node`'s own attributes give any of `names`.
fn in_attributes(node: &SyntaxNode, names: &[&str], cfg: &CfgOptions) -> Option<Level> {
    let owner = ast::AnyHasAttrs::cast(node.clone())?;
    let mut found = None;
    for attr in ast::attrs_with_doc_including_inner(&owner) {
        if let ast::AnyAttr::Attr(a) = attr
            && let Some(meta) = a.meta()
        {
            in_meta(&meta, names, cfg, &mut found);
        }
    }
    found
}

fn in_meta(meta: &ast::Meta, names: &[&str], cfg: &CfgOptions, found: &mut Option<Level>) {
    match meta {
        ast::Meta::CfgAttrMeta(m) => {
            if m.cfg_predicate().is_some_and(|p| cfg.check(&CfgExpr::parse_from_ast(p)) == Some(true)) {
                m.metas().for_each(|m| in_meta(&m, names, cfg, found));
            }
        }
        ast::Meta::TokenTreeMeta(m) => {
            let word = m.path().map_or_else(String::new, |p| p.syntax().text().to_string());
            let at = if word == "expect" { Some(Level::Allow) } else { level(&word) };
            let (Some(at), Some(tokens)) = (at, m.token_tree()) else { return };
            let text: String = tokens.syntax().text().to_string().split_whitespace().collect();
            let inner = text.trim_start_matches('(').trim_end_matches(')');
            if inner.split(',').any(|n| names.contains(&n)) && *found != Some(Level::Forbid) {
                *found = Some(at);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(kind: Kind, source: &str, flags: &Flags) -> Level {
        let tree = ra_ap_syntax::SourceFile::parse(source, ra_ap_syntax::Edition::CURRENT).tree();
        let innermost = tree.syntax().descendants().filter_map(ast::Fn::cast).last().expect("a function");
        let nodes: Vec<_> = innermost.syntax().ancestors().collect();
        level_at(kind, &nodes, &CfgOptions::default(), flags)
    }

    fn args(words: &[&str]) -> Flags {
        let mut flags = Flags::default();
        flags.add_args(&words.iter().map(|&w| w.to_owned()).collect::<Vec<_>>());
        flags
    }

    #[test]
    fn the_innermost_attribute_decides() {
        let none = Flags::default();
        assert_eq!(at(Kind::Broken, "fn f() {}", &none), Level::Warn);
        let source = "#![deny(rustdoc::all)]\n#[allow(rustdoc::broken_intra_doc_links)]\nmod m { fn f() {} }";
        assert_eq!(at(Kind::Broken, source, &none), Level::Allow);
        assert_eq!(at(Kind::Private, source, &none), Level::Deny);
        let in_mod = "mod m { #![expect(rustdoc::private_intra_doc_links, reason = \"a, b\")] fn f() {} }";
        assert_eq!(at(Kind::Private, in_mod, &none), Level::Allow);
        assert_eq!(at(Kind::Broken, "#[cfg_attr(nope, allow(rustdoc::all))] fn f() {}", &none), Level::Warn);
        assert_eq!(at(Kind::Broken, "#[cfg_attr(not(nope), allow(rustdoc::all))] fn f() {}", &none), Level::Allow);
    }

    #[test]
    fn warnings_raise_a_warn_and_nothing_else() {
        assert_eq!(at(Kind::Broken, "fn f() {}", &args(&["-D", "warnings"])), Level::Deny);
        assert_eq!(at(Kind::Broken, "#[allow(rustdoc::all)] fn f() {}", &args(&["-Dwarnings"])), Level::Allow);
        assert_eq!(at(Kind::Broken, "#![deny(warnings)]\nfn f() {}", &Flags::default()), Level::Deny);
        let forbid = args(&["--forbid=rustdoc::broken-intra-doc-links", "--cfg", "docsrs"]);
        assert_eq!(at(Kind::Broken, "#[allow(rustdoc::all)] fn f() {}", &forbid), Level::Forbid);
    }

    #[test]
    fn a_cap_lowers_and_a_forced_warning_stays() {
        let deny = "#[deny(rustdoc::all)] fn f() {}";
        assert_eq!(at(Kind::Broken, deny, &args(&["--cap-lints", "allow"])), Level::Allow);
        assert_eq!(at(Kind::Broken, deny, &args(&["-Drustdoc::all", "--cap-lints=warn"])), Level::Warn);
        assert_eq!(at(Kind::Broken, "fn f() {}", &args(&["--cap-lints", "deny"])), Level::Warn);
        let forced = args(&["--force-warn", "rustdoc::broken-intra-doc-links", "-D", "warnings", "--cap-lints=allow"]);
        assert_eq!(at(Kind::Broken, deny, &forced), Level::Warn);
        assert_eq!(at(Kind::Broken, "#[allow(rustdoc::all)] fn f() {}", &forced), Level::Warn);
        assert_eq!(at(Kind::Private, deny, &forced), Level::Allow);
    }

    #[test]
    fn a_manifest_sets_levels_for_the_package_that_asks() {
        let workspace = "[workspace.lints.rustdoc]\nall = { level = \"allow\", priority = -1 }\nbroken_intra_doc_links = \"deny\"\n";
        let asks = Flags::from_manifest("[lints]\nworkspace = true\n", workspace).expect("flags");
        assert_eq!(at(Kind::Broken, "fn f() {}", &asks), Level::Deny);
        assert_eq!(at(Kind::Private, "fn f() {}", &asks), Level::Allow);
        assert_eq!(Flags::from_manifest("[package]\nname = \"a\"\n", workspace), Ok(Flags::default()));
        assert!(Flags::from_manifest("[lints.rustdoc]\nall = \"loud\"\n", "").is_err());
    }
}
