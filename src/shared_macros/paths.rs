//! Which macros the modules of a crate have by a path: what has a `#[macro_export]` is in the crate's root, and a `pub(crate) use m;` after
//! a definition, or a `use` of one of those, gives it to the module that it is in.
//!
//! As in [`super`], what this isn't sure of is no answer: a `cfg` on the way, a module that two `mod`s have, a `use` of something that it
//! doesn't know, a name with a capital (a file keeps no `use` of one, [`Scoped::Use`]).

use super::{Defined, Node};
use crate::modtree::{Scoped, Summary, is_capital};
use crate::trail::Trail;
use crate::work::step;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// How many modules may be in each other, and how often a crate may have one file.
const DEEPEST: usize = 64;
const MOST_WAYS: usize = 8;

/// How many bytes the paths of a crate's modules may have together: each has the names of those around it.
const MOST_NAMED: usize = 1 << 22;

/// The module `name` in the module `above`, each by its path from the crate's root, which is empty.
pub(crate) fn below(above: &str, name: &str) -> String {
    if above.is_empty() { name.to_string() } else { format!("{above}::{name}") }
}

/// The module that `path` leads to from the module `from`.
pub(crate) fn along<S: AsRef<str>>(mut from: String, path: &[S]) -> String {
    for name in path {
        if !from.is_empty() {
            from.push_str("::");
        }
        from.push_str(name.as_ref());
    }
    from
}

/// The module that `module` is in.
pub(crate) fn above(module: &str) -> Option<&str> {
    if module.is_empty() { None } else { Some(module.rsplit_once("::").map_or("", |(above, _)| above)) }
}

/// Where a path in `module` that starts with `crate`, `self` or `super` goes on from, and the rest of it. `None`: it starts with a name, or
/// it leaves the crate.
pub(crate) fn start<'p, S: AsRef<str>>(module: &str, path: &'p [S]) -> Option<(String, &'p [S])> {
    let (first, mut rest) = path.split_first()?;
    let mut from = match first.as_ref() {
        "crate" => "",
        "self" => module,
        "super" => above(module)?,
        _ => return None,
    };
    while let Some((_, after)) = rest.split_first().filter(|(next, _)| next.as_ref() == "super") {
        (from, rest) = (above(from)?, after);
    }
    Some((from.to_string(), rest))
}

/// What a module has by a name.
#[derive(Clone, Copy)]
enum Entry<'a> {
    /// `None`: some macro, or not in each build.
    Macro(Option<Defined<'a>>),
    Use(&'a Trail),
}

#[derive(Default)]
struct Module<'a> {
    names: HashMap<&'a str, Vec<Entry<'a>>>,
    /// Those that a `use` without a visibility gives: what they are isn't known, and not what a `*` has by the name.
    hidden: HashSet<&'a str>,
    globs: Vec<&'a Trail>,
}

#[derive(Clone, Copy, PartialEq)]
enum Found<'a> {
    Nothing,
    Unknown,
    Is(Defined<'a>),
}

type Modules<'a> = BTreeMap<String, Module<'a>>;
type Had<'a> = Rc<Vec<(String, Defined<'a>)>>;

/// The modules of each crate that has a macro by a path, with the names that such a macro may have ([`names`]).
#[derive(Default)]
pub(crate) struct Paths<'a> {
    crates: Vec<(Modules<'a>, HashSet<&'a str>)>,
    /// The crates that have a file, and the module that it is there.
    homes: HashMap<&'a Path, Vec<(usize, String)>>,
    /// The roots of the crates whose modules have too long paths together ([`MOST_NAMED`]): nothing is known of their macros by a path.
    cut: Vec<&'a Path>,
    known: RefCell<HashMap<(usize, &'a str), Had<'a>>>,
}

/// What [`super::Walk`] knows of the files.
pub(super) struct Read<'r, 'a> {
    /// Those that are read, each by the path that the others have it by.
    pub(super) files: &'r HashSet<&'a Path>,
    pub(super) summaries: &'a HashMap<PathBuf, Summary>,
    /// What each `mod name;` of a file loads.
    pub(super) below: &'r HashMap<Node<'a>, Rc<Vec<Vec<Node<'a>>>>>,
    /// The macro that a `use m;`, by its place among a file's [`Scoped`]s, is after.
    pub(super) named: &'r HashMap<(Node<'a>, usize), Option<Defined<'a>>>,
}

impl<'a> Paths<'a> {
    pub(super) fn of(roots: &[&'a Path], read: &Read<'_, 'a>) -> Paths<'a> {
        let mut out = Paths::default();
        let is_exported = |s: &Summary| s.scopes.items.iter().any(|item| matches!(item, Scoped::Rules { exported: true, .. }));
        let exporting = read.summaries.iter().filter(|(_, s)| is_exported(s)).filter_map(|(file, _)| read.files.get(file.as_path()));
        let giving: HashSet<usize> = read.named.keys().map(|((file, _), _)| file).chain(exporting).map(|file| address(file)).collect();
        if giving.is_empty() {
            return out;
        }
        let walked: Vec<(Node<'_>, HashSet<(usize, bool)>)> =
            roots.iter().map(|root| ((*root, true), reached((*root, true), read))).collect();
        let has_one = |files: &HashSet<(usize, bool)>, of: &HashSet<usize>| files.iter().any(|(file, _)| of.contains(file));
        let of_giving: HashSet<usize> =
            walked.iter().filter(|(_, files)| has_one(files, &giving)).flat_map(|(_, files)| files).map(|(file, _)| *file).collect();
        // One that gives none counts for the files that it has with one that does.
        for (root, _) in walked.iter().filter(|(_, files)| has_one(files, &of_giving)) {
            let Some((modules, homes)) = modules(*root, read, &mut out.cut) else { continue };
            let names = names(&modules);
            if names.is_empty() {
                // Files that other crates have too are asked for there: here no path has a macro.
                out.live(homes, usize::MAX);
                continue;
            }
            out.live(homes, out.crates.len());
            out.crates.push((modules, names));
        }
        out
    }

    /// The files `homes` are in the crate `of`.
    fn live(&mut self, homes: Vec<(&'a Path, String)>, of: usize) {
        for (file, module) in homes {
            self.homes.entry(file).or_default().push((of, module));
        }
    }

    pub(crate) fn cut(&self) -> Vec<PathBuf> {
        self.cut.iter().map(|root| root.to_path_buf()).collect()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.crates.is_empty()
    }

    /// The module that `file` is. `None` where it is more than one, or where no macro has a path.
    pub(crate) fn module_of(&self, file: &Path) -> Option<&str> {
        let homes = self.homes.get(file)?;
        let (_, module) = homes.first()?;
        let is_one = homes.iter().all(|(of, other)| *of != usize::MAX && other == module);
        is_one.then_some(module)
    }

    /// The modules that have a macro `name` by a path, the same in each crate that has `file`.
    pub(crate) fn having(&self, file: &Path, name: &'a str) -> Had<'a> {
        let homes = self.homes.get(file).map_or(&[][..], Vec::as_slice);
        let Some(first) = homes.first().map(|(of, _)| self.in_crate(*of, name)) else { return Rc::default() };
        if homes[1..].iter().all(|(of, _)| self.in_crate(*of, name) == first) { first } else { Rc::default() }
    }

    fn in_crate(&self, of: usize, name: &'a str) -> Had<'a> {
        let Some((modules, _)) = self.crates.get(of).filter(|(_, names)| names.contains(name)) else { return Rc::default() };
        if let Some(known) = self.known.borrow().get(&(of, name)) {
            return Rc::clone(known);
        }
        let may = |m: &Module<'_>| !m.globs.is_empty() || m.names.contains_key(name);
        let asked = modules.iter().filter(|(_, m)| may(m));
        let found = asked.filter_map(|(path, _)| match look(modules, path, name, &mut Vec::new()) {
            Found::Is(of) => Some((path.clone(), of)),
            _ => None,
        });
        let found = Rc::new(found.collect());
        self.known.borrow_mut().insert((of, name), Rc::clone(&found));
        found
    }
}

/// The names that some module has a macro by: most calls are of none, and no module is asked for them.
fn names<'a>(modules: &Modules<'a>) -> HashSet<&'a str> {
    let all = || modules.values().flat_map(|m| &m.names).flat_map(|(name, entries)| entries.iter().map(|entry| (*name, *entry)));
    let mut out: HashSet<&str> = all().filter(|(_, entry)| matches!(entry, Entry::Macro(Some(_)))).map(|(name, _)| name).collect();
    out.retain(|name| !is_capital(name));
    // What a `use` gives another name, and what another `use` gives that one.
    let mut before = 0;
    while before != out.len() {
        before = out.len();
        let handed =
            all().filter(|(_, entry)| matches!(entry, Entry::Use(path) if path.last().is_some_and(|last| out.contains(last.as_str()))));
        let handed: Vec<&str> = handed.map(|(name, _)| name).collect();
        out.extend(handed);
    }
    out
}

/// Which of the files read `file` is: each has one path there, and hashing that costs more.
fn address(file: &Path) -> usize {
    file.as_os_str().as_encoded_bytes().as_ptr().addr()
}

/// The files that the crate with the root `root` has, by their [`address`]es, each with whether its modules live beside it.
fn reached<'a>(root: Node<'a>, read: &Read<'_, 'a>) -> HashSet<(usize, bool)> {
    let mut out = HashSet::from([(address(root.0), root.1)]);
    let mut todo = vec![root];
    while let Some(node) = todo.pop() {
        step(1);
        let files = read.below.get(&node).into_iter().flat_map(|below| below.iter().flatten());
        todo.extend(files.filter(|(file, beside)| out.insert((address(file), *beside))));
    }
    out
}

/// The modules of the crate with the root `root`, and which its files are. `None` for one that has files in too many ways, or modules with too long
/// paths, which then is in `cut`.
fn modules<'a>(root: Node<'a>, read: &Read<'_, 'a>, cut: &mut Vec<&'a Path>) -> Option<(Modules<'a>, Vec<(&'a Path, String)>)> {
    let mut out = Modules::new();
    let mut homes = Vec::new();
    let mut ways: HashMap<Node<'_>, usize> = HashMap::new();
    let mut todo = vec![(root, String::new(), true, 0)];
    let mut named = 0;
    while let Some((node, module, sure, depth)) = todo.pop() {
        step(1);
        let times = ways.entry(node).or_default();
        *times += 1;
        named += module.len();
        if named > MOST_NAMED {
            cut.push(root.0);
            return None;
        }
        if *times > MOST_WAYS || depth > DEEPEST {
            return None;
        }
        homes.push((node.0, module.clone()));
        let mut here = (module, sure);
        out.entry(here.0.clone()).or_default();
        let Some(summary) = read.summaries.get(node.0) else { continue };
        let sure = sure && summary.cfgs.is_empty();
        here.1 = sure;
        let mut around = Vec::new();
        for (at, item) in summary.scopes.items.iter().enumerate() {
            step(1);
            match item {
                Scoped::Rules { exported: false, .. } => {}
                Scoped::Rules { name, at, sure, .. } => {
                    let of = (*sure && here.1).then_some(Defined { file: node.0, from: at.start, to: at.end });
                    out.entry(String::new()).or_default().names.entry(name).or_default().push(Entry::Macro(of));
                }
                Scoped::Use { path, name, sure } => {
                    let module = out.entry(here.0.clone()).or_default();
                    let sure = *sure && here.1;
                    let Some(name) = name else {
                        // What isn't there in each build has no names that are sure, and hides none that are.
                        module.globs.extend(sure.then_some(path));
                        continue;
                    };
                    let entry = match read.named.get(&(node, at)) {
                        _ if !sure => Entry::Macro(None),
                        Some(of) => Entry::Macro(*of),
                        None => Entry::Use(path),
                    };
                    module.names.entry(name).or_default().push(entry);
                }
                Scoped::Hidden { name } => {
                    out.entry(here.0.clone()).or_default().hidden.insert(name);
                }
                Scoped::File { module, sure, .. } => {
                    let files = read.below.get(&node).map_or(&[][..], |below| &below[*module]);
                    let sure = *sure && here.1 && files.len() == 1;
                    let name = summary.mods[*module].name.trim_start_matches("r#");
                    todo.extend(files.iter().map(|child| (*child, below(&here.0, name), sure, depth + 1)));
                }
                Scoped::Open { name, sure, .. } => {
                    let inner = (below(&here.0, name), here.1 && *sure);
                    named += inner.0.len();
                    if named > MOST_NAMED {
                        cut.push(root.0);
                        return None;
                    }
                    out.entry(inner.0.clone()).or_default();
                    around.push(std::mem::replace(&mut here, inner));
                }
                Scoped::Close { .. } => here = around.pop().unwrap_or(here),
            }
        }
    }
    Some((out, homes))
}

/// What `module` has by `name`. `within` are those that this is asked for.
fn look<'m, 'a>(modules: &'m Modules<'a>, module: &'m str, name: &'m str, within: &mut Vec<(String, &'m str)>) -> Found<'a> {
    step(1);
    let Some(of) = modules.get(module) else { return Found::Unknown };
    if within.len() >= DEEPEST || within.iter().any(|(m, n)| m == module && *n == name) {
        return Found::Unknown;
    }
    within.push((module.to_string(), name));
    let found = if let Some(entries) = of.names.get(name) {
        let mut all = entries.iter().map(|entry| match entry {
            Entry::Macro(of) => of.map_or(Found::Unknown, Found::Is),
            Entry::Use(path) => through(modules, module, &path.names(), within),
        });
        // Of two that differ, a `cfg` has one, or one is no macro.
        let first = all.next().unwrap_or(Found::Unknown);
        if first != Found::Nothing && all.all(|other| other == first) { first } else { Found::Unknown }
    } else if of.hidden.contains(name) {
        Found::Unknown
    } else {
        let mut found = Found::Nothing;
        for path in &of.globs {
            let Some(from) = module_at(modules, module, &path.names()) else {
                if found == Found::Nothing {
                    found = Found::Unknown;
                }
                continue;
            };
            let Some((from, _)) = modules.get_key_value(&from) else { continue };
            match (look(modules, from, name, within), found) {
                (Found::Nothing, _) | (Found::Unknown, Found::Is(_)) => {}
                (Found::Is(one), Found::Is(other)) if one != other => {
                    found = Found::Unknown;
                    break;
                }
                (now, _) => found = now,
            }
        }
        found
    };
    within.pop();
    found
}

/// What the `path` of a `use` in `module` names.
fn through<'m, 'a>(modules: &'m Modules<'a>, module: &str, path: &[&'m str], within: &mut Vec<(String, &'m str)>) -> Found<'a> {
    let Some((name, of)) = path.split_last().filter(|(name, of)| **name != "self" && !of.is_empty()) else { return Found::Unknown };
    let Some((from, _)) = module_at(modules, module, of).and_then(|from| modules.get_key_value(&from)) else { return Found::Unknown };
    look(modules, from, name, within)
}

/// The module that `path` names in `module`, by the modules alone: not one that a `use` gives a name to.
fn module_at(modules: &Modules<'_>, module: &str, path: &[&str]) -> Option<String> {
    let (from, rest) = start(module, path).unwrap_or_else(|| (module.to_string(), path));
    let at = along(from, rest);
    modules.contains_key(&at).then_some(at)
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found;

    /// It has a finding on its own line, and [`QUIET`] has none.
    const LOUD: &str = "macro_rules! m { () => { pub const A: u8 = 01; }; }\n";
    const QUIET: &str = "macro_rules! m { () => { pub const A: u8 = 1; }; }\n";
    const HAND_ON: &str = "pub(crate) use m;\n";

    /// Where a `01` is found in a crate of `lib`, whose modules `a`, `d` and `e` have the other texts.
    fn zeros(lib: &str, a: &str, d: &str, e: &str) -> Vec<String> {
        let lib = format!("mod a;\nmod d;\nmod e;\n{lib}");
        found(&[("src/lib.rs", &lib), ("src/a.rs", a), ("src/d.rs", d), ("src/e.rs", e)], Lint::ZeroPrefixedLiteral)
    }

    /// Each as clippy 1.100.1 has it, by hand (2026-12-30).
    #[test]
    fn a_path_or_a_use_names_the_macro_of_a_module() {
        let of_d = format!("{LOUD}{HAND_ON}");
        for a in [
            "crate::d::m!();\n",
            "super::d::m!();\n",
            "use crate::d::m;\nm!();\n",
            "use crate::d::m;\nr#m!();\n",
            "use crate::d;\nd::m!();\n",
            "use crate::d as f;\nf::m!();\n",
            "use crate::d::{self};\nd::m!();\n",
            "use crate::d::*;\nm!();\n",
            "use std::fmt::*;\nuse crate::d::*;\nm!();\n",
            "pub fn f() { use crate::d::m; m!(); }\n",
            "use crate::d::m;\nmod i { use super::*; m!(); }\n",
            "mod i { super::super::d::m!(); }\n",
            "macro_rules! w { () => { mod i { crate::d::m!(); } }; }\nw!();\n",
        ] {
            assert_eq!(zeros("", a, &of_d, ""), ["src/d.rs:1"], "{a}");
        }
        for lib in ["d::m!();\n", "self::d::m!();\n", "use d::m;\nm!();\n", "m!();\nuse d::m;\n"] {
            assert_eq!(zeros(lib, "", &of_d, ""), ["src/d.rs:1"], "{lib}");
        }
        for own in ["m!();\n", "self::m!();\n"] {
            assert_eq!(zeros("", "", &format!("{of_d}{own}"), ""), ["src/d.rs:1"], "{own}");
        }
        assert_eq!(zeros("mod i { m!(); }\n", "", &of_d, ""), [""; 0]);
    }

    #[test]
    fn an_exported_macro_is_in_the_root() {
        let of_d = format!("#[macro_export]\n{LOUD}");
        for a in ["crate::m!();\n", "use crate::m;\nm!();\n", "use crate::*;\nm!();\n"] {
            assert_eq!(zeros("", a, &of_d, ""), ["src/d.rs:2"], "{a}");
        }
        assert_eq!(zeros("m!();\n", "", &of_d, ""), ["src/d.rs:2"]);
        // In what another macro writes.
        let outer = "macro_rules! o { () => { $crate::m!(); }; }\n";
        assert_eq!(zeros("", "", &format!("{of_d}{outer}o!();\n"), ""), ["src/d.rs:2"]);
        let of_e = format!("{outer}pub(crate) use o;\n");
        assert_eq!(zeros("", "crate::e::o!();\n", &of_d, &of_e), ["src/d.rs:2"]);
        // By its name alone, where the call is.
        let of_e = of_e.replace("$crate::", "");
        assert_eq!(zeros("", "use crate::{m, e::o};\no!();\n", &of_d, &of_e), ["src/d.rs:2"]);
    }

    #[test]
    fn a_use_hands_a_macro_on() {
        let of_d = format!("{LOUD}{HAND_ON}");
        for lib in [
            "pub(crate) use d::m;\n",
            "pub(crate) use d::*;\n",
            "pub(crate) use crate::d::{m};\n",
            "mod f { pub(crate) use crate::d::m; }\npub(crate) use f::*;\n",
        ] {
            assert_eq!(zeros(lib, "crate::m!();\n", &of_d, ""), ["src/d.rs:1"], "{lib}");
        }
        assert_eq!(zeros("", "crate::d::n!();\n", &format!("{LOUD}pub(crate) use m as n;\n"), ""), ["src/d.rs:1"]);
        // Which `use`s hand each other on.
        assert_eq!(zeros("", "crate::d::m!();\n", "pub(crate) use crate::e::*;\n", "pub(crate) use crate::d::*;\n"), [""; 0]);
    }

    /// The last one before the `use`, and the one of the innermost scope.
    #[test]
    fn the_nearest_macro_has_the_name() {
        assert_eq!(zeros("", "crate::d::m!();\n", &format!("{QUIET}{HAND_ON}{LOUD}"), ""), [""; 0]);
        assert_eq!(zeros("", "crate::d::m!();\n", &format!("{LOUD}{HAND_ON}{QUIET}"), ""), ["src/d.rs:1"]);
        let in_a_body = "use crate::d::m;\npub fn f() { use crate::e::m; m!(); }\n";
        let (loud, quiet) = (format!("{LOUD}{HAND_ON}"), format!("{QUIET}{HAND_ON}"));
        assert_eq!(zeros("", in_a_body, &loud, &quiet), [""; 0]);
        assert_eq!(zeros("", in_a_body, &quiet, &loud), ["src/e.rs:1"]);
        assert_eq!(zeros("", &format!("use crate::d::m;\nmod i {{ {QUIET} m!(); }}\n"), &loud, ""), [""; 0]);
    }

    /// What a `cfg` decides, and what may be of another crate.
    #[test]
    fn a_path_that_is_not_sure_is_left_alone() {
        let (loud, quiet) = (format!("{LOUD}{HAND_ON}"), format!("{QUIET}{HAND_ON}"));
        let either = format!("#[cfg(windows)]\n{LOUD}#[cfg(not(windows))]\n{QUIET}{HAND_ON}");
        assert_eq!(zeros("", "crate::d::m!();\n", &either, ""), [""; 0]);
        let uses = "#[cfg(windows)]\nuse crate::d::m;\n#[cfg(not(windows))]\nuse crate::e::m;\nm!();\n";
        assert_eq!(zeros("", uses, &loud, &quiet), [""; 0]);
        assert_eq!(zeros("", "crate::m!();\n", &format!("#[cfg_attr(windows, macro_export)]\n{LOUD}"), ""), [""; 0]);
        for a in ["use other::m;\nm!();\n", "use crate::d::m;\npub fn f() { use other::*; m!(); }\n", "::d::m!();\n"] {
            assert_eq!(zeros("", a, &loud, ""), [""; 0], "{a}");
        }
        let two = "#[cfg(windows)]\n#[path = \"d.rs\"]\nmod f;\n#[cfg(not(windows))]\n#[path = \"e.rs\"]\nmod f;\n";
        assert_eq!(zeros(two, "crate::f::m!();\n", &loud, &quiet), [""; 0]);
        // A `use` by name comes before a `*`, for the modules below too, whatever its visibility.
        for given in ["use e::m;\n", "use other::m;\n", "use other::n as m;\n", "#[cfg(windows)]\nuse e::m;\n"] {
            for lib in [format!("pub(crate) use d::*;\n{given}"), format!("{given}pub(crate) use d::*;\n")] {
                for a in ["super::m!();\n", "crate::m!();\n", "use super::*;\nm!();\n", "use crate::m;\nm!();\n"] {
                    assert_eq!(zeros(&lib, a, &loud, &quiet), [""; 0], "{lib}{a}");
                }
                assert_eq!(zeros(&format!("{lib}mod i {{ use super::*; m!(); }}\n"), "", &loud, &quiet), [""; 0], "{lib}");
            }
        }
        // The other way round, the `use` of the module around is followed where the file has it.
        let below = "pub(crate) use e::*;\nuse d::m;\nmod i { use super::*; m!(); }\n";
        assert_eq!(zeros(below, "", &loud, &quiet), ["src/d.rs:1"]);
        // One of another name hides nothing, nor does a module.
        for given in ["use e::n;\n", "use e::m::{self};\n"] {
            assert_eq!(zeros(&format!("pub(crate) use d::*;\n{given}"), "super::m!();\n", &loud, ""), ["src/d.rs:1"], "{given}");
        }
    }
}
