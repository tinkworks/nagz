//! The lints on how a crate lays out its modules: `inline_modules`, `mod_module_files` and `self_named_module_files`, ported from clippy's
//! `module_style.rs` at its `rust-1.100.0` tag, `definition_in_module_root`, from its `definition_in_module_root.rs`, and `too_long_first_doc_paragraph` on the docs in a module's file;
//! rustc's `non_snake_case` on the name of a module that is in a file; and `duplicated_attributes` on a level in a module's file that its `mod` sets too.
//!
//! They need what a crate's `mod`s load ([`Crate`]). An inline module of tests is left alone, and so is what a `#[path]` puts elsewhere. But clippy
//! passes over a module where all three are allowed, and what is in it is then as if that one weren't there ([`is_seen`]).

use crate::cfg;
use crate::gated::{above, builds_of, levels_in, levels_of};
use crate::krate::{Crate, Load, Module};
use crate::names::Names;
use crate::nesting;
use crate::outline::{At, Attrs, Item, attrs_of, metas};
use crate::source::{LineIndex, cfg_attr, head_start, own_attrs};
use crate::syntax::exported_docs::TOO_LONG;
use crate::syntax::levels_of_file;
use crate::texts::Texts;
use crate::work::counted;
use crate::{Config, Finding, Level, Lint};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, TextSize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

/// What takes a finding: its file, the lint, where, what it says and its levels.
type Add<'a> = dyn FnMut(&Path, Lint, At, &str, BTreeSet<Level>) + 'a;

/// What is around a module in one build, of the modules that clippy sees there ([`is_seen`]).
#[derive(Clone, Copy, Default)]
struct Around {
    /// The innermost inline module, over files too, is one of tests.
    tests: bool,
    /// The innermost file that isn't the root is loaded by a `#[path]`.
    by_path: bool,
    /// That file's module.
    file: Option<usize>,
}

/// The lints of clippy's `ModStyle`.
const OF_STYLE: [Lint; 3] = [Lint::InlineModules, Lint::ModModuleFiles, Lint::SelfNamedModuleFiles];

/// Does clippy keep `module` in mind, in the build that `test` says, for what is in it? Not where each of the three is allowed, which its pass
/// asks first (`check_item`): checked by nagz or not.
fn is_seen(config: &Config, module: &Module<'_>, test: bool) -> bool {
    let cfgs: Vec<&str> = module.attrs.cfg.iter().map(String::as_str).collect();
    OF_STYLE.iter().any(|&lint| !config.allows_lint(lint, test, &cfgs, module.attrs.levels.iter().map(String::as_str)))
}

/// Every finding in a crate, with its file. `root` is the tree's, which a message's path leaves out.
pub(crate) fn check(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>, root: &Path, out: &mut Vec<(PathBuf, Finding)>) {
    let on = |lint| config.on.has(lint);
    let of_this_file = [
        Lint::DefinitionInModuleRoot,
        Lint::DuplicatedAttributes,
        Lint::InlineModules,
        Lint::ModModuleFiles,
        Lint::NonSnakeCase,
        Lint::SelfNamedModuleFiles,
        Lint::TooLongFirstDocParagraph,
    ];
    if !of_this_file.into_iter().any(on) {
        return;
    }
    let mut add = |file: &Path, lint: Lint, at: At, message: &str, levels: BTreeSet<Level>| {
        if !levels.is_empty() {
            crate::work::found(lint);
        }
        let At { line, column } = at;
        let suggestion = crate::suggest::always_of(lint);
        let finding = |level| Finding { lint, level, line, column, message: message.to_string(), suggestion: suggestion.clone() };
        out.extend(levels.into_iter().map(|level| (file.to_path_buf(), finding(level))));
    };
    let loads: HashMap<usize, &Load> = krate.loads.iter().map(|load| (load.module, load)).collect();
    // A module is after what it is in. Each in the build without `cfg(test)`, and in the one with it.
    let mut around = vec![[Around::default(); 2]; krate.modules.len()];
    // The files that load one by its name, with the modules they load, and in which of the two builds.
    let mut holders: HashMap<usize, Vec<(usize, bool)>> = HashMap::new();
    let of_style = OF_STYLE.into_iter().any(on);
    // What the levels of the last inline module are, and what they go by: the next one is often beside it.
    let mut last = None;
    for (i, module) in krate.modules.iter().enumerate() {
        let outer = module.parent.map_or_default(|parent| around[parent]);
        let found = module.parent.and_then(|parent| {
            let (item, _) = krate.modules[parent].children.iter().find(|(_, children)| children.contains(&i))?;
            Some((parent, *item))
        });
        let Some((parent, item)) = found else {
            around[i] = outer;
            continue;
        };
        let Item::Mod(m) = &krate.modules[parent].items[item] else { continue };
        let seen = [false, true].map(|test| of_style && is_seen(config, module, test));
        around[i] = outer;
        if let Some(load) = loads.get(&i) {
            for test in [false, true].into_iter().filter(|&test| seen[usize::from(test)]) {
                let outer = outer[usize::from(test)];
                if let (Some(file), false) = (outer.file, load.by_path) {
                    holders.entry(file).or_default().push((i, test));
                }
                around[i][usize::from(test)] = Around { tests: outer.tests, by_path: load.by_path, file: Some(i) };
            }
            if let Some(at) = m.odd_name.filter(|_| on(Lint::NonSnakeCase)) {
                let levels = levels_of(krate, config, Lint::NonSnakeCase, module, &Attrs::default());
                let message = format!("module `{}` should have a snake case name", m.name);
                add(krate.modules[parent].file, Lint::NonSnakeCase, at, &message, levels);
            }
        } else {
            let of_tests = [false, true].map(|test| m.attrs.cfg.iter().any(|cfg| asks_for_tests(cfg, test, config)));
            for ((inner, _), of_tests) in around[i].iter_mut().zip(seen).zip(of_tests).filter(|((_, seen), _)| *seen) {
                inner.tests |= of_tests;
            }
            if on(Lint::InlineModules) && of_tests != [true; 2] {
                let is_found = |test: bool| {
                    let outer = outer[usize::from(test)];
                    !of_tests[usize::from(test)] && !outer.tests && !outer.by_path
                };
                let key = (above(krate, module), [false, true].map(is_found));
                let levels = match &last {
                    Some((known, levels)) if *known == key => BTreeSet::clone(levels),
                    _ => levels_in(krate, config, Lint::InlineModules, module, &Attrs::default(), &is_found),
                };
                last = Some((key, levels.clone()));
                add(module.file, Lint::InlineModules, m.head, "inline module found", levels);
            }
        }
    }
    styles(krate, config, root, &holders, &mut add);
    if on(Lint::TooLongFirstDocParagraph) {
        long_docs(krate, config, &mut add);
    }
    if on(Lint::DuplicatedAttributes) {
        duplicated(krate, config, texts, &mut add);
    }
    if on(Lint::DefinitionInModuleRoot) {
        definitions(krate, config, texts, &mut add);
    }
}

/// `mod_module_files` and `self_named_module_files`. `holders` are the files that load one by its name, with the modules they load, and in which of
/// the two builds.
fn styles(krate: &Crate<'_>, config: &Config, root: &Path, holders: &HashMap<usize, Vec<(usize, bool)>>, add: &mut Add<'_>) {
    let on = |lint| config.on.has(lint);
    let top = At { line: 1, column: 1 };
    let own = Attrs::default();
    for load in krate.loads.iter().filter(|load| !load.by_path) {
        let module = &krate.modules[load.module];
        let shown = load.file.strip_prefix(root).unwrap_or(&load.file);
        if shown.ends_with("mod.rs") {
            if on(Lint::ModModuleFiles) && !is_in_tests(shown) {
                let levels = levels_of(krate, config, Lint::ModModuleFiles, module, &own);
                add(&load.file, Lint::ModModuleFiles, top, &format!("`mod.rs` files are not allowed, found `{}`", shown.display()), levels);
            }
        } else if on(Lint::SelfNamedModuleFiles)
            && let Some(inside) = holders.get(&load.module)
        {
            // A build that has none of the files in it has nothing to move.
            let has = |&(m, test): &(usize, bool)| builds_of(krate, config, &krate.modules[m], &own).contains(&test);
            let builds: HashSet<bool> = inside.iter().filter(|held| has(held)).map(|(_, test)| *test).collect();
            let levels = levels_in(krate, config, Lint::SelfNamedModuleFiles, module, &own, &|test| builds.contains(&test));
            let message = format!("`mod.rs` files are required, found `{}`", shown.display());
            add(&load.file, Lint::SelfNamedModuleFiles, top, &message, levels);
        }
    }
}

/// `definition_in_module_root`: what each `mod.rs` defines, however the crate loads it. The outline of a file doesn't say where its items are, so
/// those files alone are parsed for it, and only where something turns it on.
fn definitions(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>, add: &mut Add<'_>) {
    let (lint, may) = (Lint::DefinitionInModuleRoot, &krate.may_be_set);
    for load in krate.loads.iter().filter(|load| load.file.ends_with("mod.rs")) {
        let module = &krate.modules[load.module];
        let Some(text) = texts.read(&load.file) else { continue };
        // Where the lint is allowed only an attribute in the file turns it on, and that names it or its group: no other file is parsed.
        let is_on = !levels_of(krate, config, lint, module, &Attrs::default()).is_empty();
        if !is_on && !["definition_in_module_root", "restriction"].iter().any(|name| text.contains(name)) {
            continue;
        }
        let Some(file) = nesting::tree_in(&text, config.edition) else { continue };
        let lines = LineIndex::new(&text);
        // Each with the attributes of what is around it.
        let mut todo: Vec<(SyntaxNode, Attrs)> = vec![(file.syntax().clone(), Attrs::default())];
        while let Some((node, around)) = todo.pop() {
            for child in counted(node.children()) {
                // An inline module has no file of its own, and what is in one is left alone.
                if child.kind() == SyntaxKind::MODULE {
                    continue;
                }
                let Some(own) = attrs_of(metas(&child, may), may) else { continue };
                let attrs = around.then(&own);
                if defines(&child) {
                    let (line, column) = lines.position(&text, head_start(&child));
                    let levels = levels_of(krate, config, lint, module, &attrs);
                    add(&load.file, lint, At { line, column }, "definition in module root file", levels);
                }
                todo.push((child, attrs));
            }
        }
    }
}

/// Is `node` an item that defines something, and none of a trait's, an `impl`'s or an `extern` block's? A macro that other crates may call is for
/// the root of its own.
fn defines(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    if node.parent().is_some_and(|list| matches!(list.kind(), K::ASSOC_ITEM_LIST | K::EXTERN_ITEM_LIST)) {
        return false;
    }
    match node.kind() {
        K::CONST | K::ENUM | K::EXTERN_BLOCK | K::FN | K::IMPL | K::STATIC | K::STRUCT | K::TRAIT | K::TYPE_ALIAS | K::UNION => true,
        K::MACRO_DEF | K::MACRO_RULES => !own_attrs(node).any(|a| a == "macro_export" || a.starts_with("macro_export(")),
        _ => false,
    }
}

/// `too_long_first_doc_paragraph` in the files of modules.
fn long_docs(krate: &Crate<'_>, config: &Config, add: &mut Add<'_>) {
    let lint = Lint::TooLongFirstDocParagraph;
    let names = std::cell::OnceCell::new();
    for load in &krate.loads {
        let module = &krate.modules[load.module];
        let (Some(at), Some(parent)) = (load.long_docs, module.parent) else { continue };
        let levels = levels_of(krate, config, lint, module, &Attrs::default());
        if levels.is_empty() {
            continue;
        }
        let item = krate.modules[parent].children.iter().find(|(_, children)| children.contains(&load.module)).map(|(item, _)| *item);
        let is_exported = |item| names.get_or_init(|| Names::new(krate)).exported(parent, item);
        if config.check_private_items || item.is_some_and(is_exported) {
            add(&load.file, lint, at, TOO_LONG, levels);
        }
    }
}

/// `duplicated_attributes` between a `mod` and the `#![..]`s of its file, which rustc reads as one list. What the file repeats by itself is
/// found with the file, so only the first of each level is one here; where that is a repeat of the file's own in the other build, the report has it once
/// (`add_crate_wide` in `tree.rs`). A file is parsed only when its outline says that it repeats one.
fn duplicated(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>, add: &mut Add<'_>) {
    let lint = Lint::DuplicatedAttributes;
    for load in krate.loads.iter().filter(|load| load.own_levels > 0) {
        let module = &krate.modules[load.module];
        let Some(parent) = module.parent.map(|parent| &krate.modules[parent]) else { continue };
        let item = parent.children.iter().find(|(_, children)| children.contains(&load.module)).map(|(item, _)| &parent.items[*item]);
        let Some(Item::Mod(m)) = item.filter(|item| matches!(item, Item::Mod(m) if !m.attrs.levels.is_empty())) else { continue };
        let cfgs: Vec<String> = module.attrs.cfg.iter().map(|cfg| format!("cfg({cfg})")).collect();
        let config = &*config.under(std::iter::once(cfgs.iter()));
        let own = || load.attrs.levels.iter().skip(load.attrs.levels.len() - load.own_levels);
        let repeated = [false, true].map(|test| {
            let (on_mod, in_file) = (levels_set(m.attrs.levels.iter(), test, config), levels_set(own(), test, config));
            on_mod.intersection(&in_file).cloned().collect::<BTreeSet<_>>()
        });
        if repeated.iter().all(BTreeSet::is_empty) || levels_of(krate, config, lint, module, &Attrs::default()).is_empty() {
            continue;
        }
        let Some(text) = texts.read(&load.file) else { continue };
        let Some(file) = nesting::tree_in(&text, config.edition) else { continue };
        // Each place, with the builds in which it is a repeat.
        let mut places: BTreeMap<TextSize, Vec<bool>> = BTreeMap::new();
        for (test, mut left) in [false, true].into_iter().zip(repeated) {
            for (level, at) in levels_of_file(file.syntax(), test, config) {
                if left.remove(&level) {
                    places.entry(at).or_default().push(test);
                }
            }
        }
        let lines = LineIndex::new(&text);
        for (at, builds) in places {
            let (line, column) = lines.position(&text, at);
            let levels = levels_in(krate, config, lint, module, &Attrs::default(), &|test| builds.contains(&test));
            add(&load.file, lint, At { line, column }, "duplicated attribute", levels);
        }
    }
}

/// What the attributes `levels` of an outline set in the build that `test` says, as [`levels_of_file`] has it.
fn levels_set<'t>(levels: impl Iterator<Item = &'t String>, test: bool, config: &Config) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for text in levels {
        let given = match cfg_attr(text) {
            Some((when, given)) if config.gives_here(when, test) == Some(true) => given,
            Some(_) => continue,
            None => vec![text.as_str()],
        };
        for (name, lints) in given.into_iter().filter_map(|t| t.strip_suffix(')')?.split_once('(')) {
            out.extend(cfg::split(lints).into_iter().filter(|l| !l.is_empty() && !l.contains('=')).map(|lint| format!("{name}:{lint}")));
        }
    }
    out
}

/// Clippy's `requires_test_cfg`: `test`, or an `all` with one. One that a `cfg_attr` gives is there in the build `test` unless the condition
/// is known to be off in it.
fn asks_for_tests(predicate: &str, test: bool, config: &Config) -> bool {
    if let Some((when, given)) = crate::outline::cfg_given(predicate) {
        return asks_for_tests(given, test, config)
            && cfg::holds_here(when, test, &config.features, config.build_target.as_deref()) != Some(false);
    }
    let all = predicate.strip_prefix("all(").and_then(|rest| rest.strip_suffix(')'));
    predicate == "test" || all.is_some_and(|list| cfg::split(list).into_iter().any(|one| asks_for_tests(one, test, config)))
}

/// Is `file` in a directory `tests` that no `src` is around? Tests share code in a `mod.rs` there.
fn is_in_tests(file: &Path) -> bool {
    let names = file.components().filter_map(|c| if let Component::Normal(name) = c { Some(name) } else { None });
    names.take_while(|name| *name != "src").any(|name| name == "tests")
}

/// What the lints of this file get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::InlineModules => {
            "a module in a function's body, which is left alone in most files; one that is in the arguments of a macro; one in a file that a macro's \
             `mod` loads"
        }
        Lint::DefinitionInModuleRoot => {
            "an item that is in the arguments of a macro, in a file that a macro's `mod` loads or under an attribute that a macro replaces it for"
        }
        _ => {
            "a file that a `mod` in a macro loads; a workspace that isn't at the root of what nagz reads, whose directory the message has and \
             clippy's hasn't, and which may be in a directory `tests`"
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::{found as found_in, found_here as found_in_here};

    // The answers in these tests are clippy 1.100.1's (2026-12-26).

    const NONE: [&str; 0] = [];

    /// `files` with `lint` at warn in the first, which is the crate's root.
    fn warned<'a>(files: &[(&'a str, &str)], lint: Lint) -> Vec<(&'a str, String)> {
        let level = |i: usize| if i == 0 { format!("#![warn({})] ", lint.name()) } else { String::new() };
        files.iter().enumerate().map(|(i, (path, text))| (*path, level(i) + text)).collect()
    }

    fn found(files: &[(&str, &str)], lint: Lint) -> Vec<String> {
        let files = warned(files, lint);
        found_in(&files.iter().map(|(path, text)| (*path, text.as_str())).collect::<Vec<_>>(), lint)
    }

    fn found_here(files: &[(&str, &str)], lint: Lint) -> Vec<String> {
        let files = warned(files, lint);
        found_in_here(&files.iter().map(|(path, text)| (*path, text.as_str())).collect::<Vec<_>>(), lint)
    }

    #[test]
    fn an_inline_module_that_is_not_for_tests_is_found() {
        let of = |lib: &str| found(&[("src/lib.rs", lib)], Lint::InlineModules);
        assert_eq!(of("mod a {\nmod b {}\n}"), ["src/lib.rs:1", "src/lib.rs:2"]);
        assert_eq!(of("#[cfg(test)]\nmod a { mod b {} }\n#[cfg(all(unix, all(test)))]\nmod c {}\nmod d { #![cfg(test)] }"), NONE);
        assert_eq!(of("#[cfg(any(test, unix))]\nmod a {}\n#[cfg(not(test))]\nmod b {}"), ["src/lib.rs:2", "src/lib.rs:4"]);
        assert_eq!(of("#[allow(clippy::inline_modules)]\nmod a {}"), NONE);
    }

    #[test]
    fn a_cfg_that_a_cfg_attr_gives_asks_for_tests_where_it_is_given() {
        let of = |attr: &str| found_here(&[("src/lib.rs", &format!("#[{attr}]\nmod a {{\nmod b {{}}\n}}"))], Lint::InlineModules).len();
        assert_eq!([of("cfg_attr(all(), cfg(test))"), of("cfg_attr(not(windows), cfg(test))")], [0, if cfg!(windows) { 2 } else { 0 }]);
        assert_eq!(of("cfg_attr(any(unix, windows), cfg(all(test, any(unix, windows))))"), 0);
        // Given in one build of the two, or in none.
        assert_eq!([of("cfg_attr(test, cfg(test))"), of("cfg_attr(all(unix, windows), cfg(test))")], [2, 2]);
        // Clippy knows no `any`.
        assert_eq!(of("cfg(any(not(any(unix, windows)), test))"), 2);
    }

    #[test]
    fn what_is_around_an_inline_module_s_file_decides() {
        let of = |lib: &str| found(&[("src/lib.rs", lib), ("src/a.rs", "mod b {}")], Lint::InlineModules);
        assert_eq!(of("mod a;"), ["src/a.rs:1"]);
        assert_eq!(of("#[path = \"a.rs\"]\nmod c;"), NONE);
        // Only an inline module of tests counts.
        assert_eq!(of("#[cfg(test)]\nmod a;"), ["src/a.rs:1"]);
        assert_eq!(of("#[cfg(test)]\nmod t {\n#[path = \"../a.rs\"]\nmod a;\n}"), NONE);
    }

    /// The weekly run's, on the way to #275.
    #[test]
    fn a_module_where_the_three_are_allowed_is_passed_over() {
        let of = |lib: &str, a: &str| found_in(&[("src/lib.rs", lib), ("src/a.rs", a)], Lint::InlineModules);
        let on = "#[warn(clippy::inline_modules)]\nmod b {}";
        let by_path = "#[path = \"a.rs\"]\nmod c;";
        assert_eq!(of(by_path, on), ["src/a.rs:2"]);
        assert_eq!(of(by_path, &format!("mod x {{\n{on}\n}}")), ["src/a.rs:3"]);
        // Any of the three has clippy see it.
        for lint in ["inline_modules", "mod_module_files", "self_named_module_files"] {
            assert_eq!(of(&format!("#[warn(clippy::{lint})]\n{by_path}"), on), NONE, "{lint}");
            assert_eq!(of(by_path, &format!("#![expect(clippy::{lint})]\n{on}")), NONE, "{lint}");
        }
        assert_eq!(of(&format!("#[cfg(test)]\nmod t {{\n{on}\n}}"), ""), ["src/lib.rs:4"]);
        assert_eq!(of(&format!("#[cfg(test)]\n#[warn(clippy::mod_module_files)]\nmod t {{\n{on}\n}}"), ""), NONE);
        // In one of the two builds alone.
        assert_eq!(of(&format!("#[cfg_attr(test, warn(clippy::mod_module_files))]\n{by_path}"), on), ["src/a.rs:2"]);
        // A file that is loaded where all are allowed is none that has to move.
        let held = |b: &str| {
            let files = [("src/lib.rs", "#[warn(clippy::self_named_module_files)]\nmod a;"), ("src/a.rs", b), ("src/a/b.rs", "")];
            found_in_here(&files, Lint::SelfNamedModuleFiles)
        };
        assert_eq!(held("mod b;"), ["src/a.rs:1"]);
        assert_eq!(held("#[allow(clippy::self_named_module_files)]\nmod b;"), NONE);
    }

    #[test]
    fn a_mod_rs_is_found_but_for_one_that_tests_share() {
        let of = |files: &[(&str, &str)]| found(files, Lint::ModModuleFiles);
        assert_eq!(
            of(&[("src/lib.rs", "mod a;\nmod c;"), ("src/a/mod.rs", "mod b;"), ("src/a/b.rs", ""), ("src/c.rs", "")]),
            ["src/a/mod.rs:1"]
        );
        assert_eq!(of(&[("tests/it.rs", "mod a;"), ("tests/a/mod.rs", "")]), NONE);
        assert_eq!(of(&[("src/lib.rs", "mod tests;"), ("src/tests/mod.rs", "")]), ["src/tests/mod.rs:1"]);
        assert_eq!(of(&[("src/lib.rs", "#[path = \"a/mod.rs\"]\nmod b;"), ("src/a/mod.rs", "")]), NONE);
        assert_eq!(of(&[("src/lib.rs", "mod a;"), ("src/a/mod.rs", "#![allow(clippy::mod_module_files)]")]), NONE);
    }

    #[test]
    fn a_named_file_that_loads_others_is_found() {
        let of = |a: &str| {
            found_here(&[("src/lib.rs", "mod a;"), ("src/a.rs", a), ("src/a/b.rs", ""), ("src/a/c/b.rs", "")], Lint::SelfNamedModuleFiles)
        };
        assert_eq!(of("mod b;"), ["src/a.rs:1"]);
        assert_eq!(of("mod c {\nmod b;\n}"), ["src/a.rs:1"]);
        assert_eq!(of("#[cfg(test)]\nmod b;"), ["src/a.rs:1"]);
        for a in
            ["", "mod c {}", "#[path = \"a/b.rs\"]\nmod d;", "#[cfg(any())]\nmod b;", "#![allow(clippy::self_named_module_files)]\nmod b;"]
        {
            assert_eq!(of(a), NONE, "{a}");
        }
        assert_eq!(found(&[("src/lib.rs", "mod a;"), ("src/a/mod.rs", "mod b;"), ("src/a/b.rs", "")], Lint::SelfNamedModuleFiles), NONE);
    }

    #[test]
    fn what_a_mod_rs_defines_is_found() {
        let of = |text: &str| {
            let files = [("src/lib.rs", "mod a;\nstruct S;"), ("src/a/mod.rs", text), ("src/a/b.rs", "struct S;")];
            found(&files, Lint::DefinitionInModuleRoot)
        };
        for item in [
            "struct A;",
            "enum A {}",
            "union A { a: u8 }",
            "fn f() {}",
            "const _: () = ();",
            "static A: u8 = 1;",
            "impl A {}",
            "trait A { fn f(); }",
            "type A = u8;",
            "extern \"C\" { fn f(); }",
            "macro_rules! m { () => {} }",
        ] {
            assert_eq!(of(item), ["src/a/mod.rs:1"], "{item}");
        }
        for item in [
            "mod b;",
            "pub use b::S;",
            "extern crate alloc;",
            "m!();",
            "mod c { struct A; fn f() { struct B; } }",
            "#[macro_export]\nmacro_rules! m { () => {} }",
            "#[cfg(any())]\nstruct A;",
            "#[allow(clippy::definition_in_module_root)]\nfn f() { struct A; }",
        ] {
            assert_eq!(of(item), NONE, "{item}");
        }
        // An attribute on an item turns it on for what is in it, in a crate that allows it.
        let files = [("src/lib.rs", "mod a;"), ("src/a/mod.rs", "struct A;\n#[warn(clippy::definition_in_module_root)]\nstruct B;")];
        assert_eq!(found_in(&files, Lint::DefinitionInModuleRoot), ["src/a/mod.rs:3"]);
        // One in a body is an item of the file too.
        assert_eq!(of("impl A {\nfn f() {\nstruct B;\nmod c { struct D; }\n}\n}"), ["src/a/mod.rs:1", "src/a/mod.rs:3"]);
        assert_eq!(
            found(&[("src/lib.rs", "#[path = \"a/mod.rs\"]\nmod b;"), ("src/a/mod.rs", "struct A;")], Lint::DefinitionInModuleRoot),
            ["src/a/mod.rs:1"]
        );
    }

    /// #42: rustc reads the attributes of a `mod` and those in its file as one list.
    #[test]
    fn a_level_that_a_mod_and_its_file_both_set_is_found() {
        let of = |on_mod: &str, in_file: &str| {
            let lib = format!("{on_mod}\nmod a;");
            found_in_here(&[("src/lib.rs", &lib), ("src/a.rs", in_file)], Lint::DuplicatedAttributes)
        };
        let (outer, inner) = ("#[allow(dead_code)]", "#![allow(dead_code)]");
        assert_eq!(of(outer, inner), ["src/a.rs:1"]);
        assert_eq!(of("#[allow(dead_code, reason = \"a\")]", inner), ["src/a.rs:1"]);
        assert_eq!(of("#[cfg(test)]\n#[allow(dead_code)]", inner), ["src/a.rs:1"]);
        // Each once, with what the file repeats by itself.
        assert_eq!(of(outer, "#![allow(\nunused_mut,\ndead_code)]\n#![allow(dead_code)]"), ["src/a.rs:3", "src/a.rs:4"]);
        assert_eq!(of("#[allow(dead_code)]\n#[allow(dead_code)]", inner), ["src/a.rs:1", "src/lib.rs:2"]);
        for (outer, inner) in [
            ("", inner),
            (outer, ""),
            ("#[warn(dead_code)]", inner),
            (outer, "#![allow(unused_mut)]"),
            (outer, "#[allow(dead_code)]\nfn f() {}"),
            ("#[allow(dead_code, clippy::duplicated_attributes)]", inner),
            (outer, "#![allow(dead_code, clippy::duplicated_attributes)]"),
        ] {
            assert_eq!(of(outer, inner), NONE, "{outer} {inner}");
        }
        // Once, also where the file repeats it by itself in one build alone.
        let of_test = "#![cfg_attr(test, allow(dead_code))]\n#![allow(dead_code)]";
        assert_eq!(of(outer, of_test), ["src/a.rs:1", "src/a.rs:2"]);
        assert_eq!(of("", of_test), ["src/a.rs:2"]);
        let by_build = format!("#[cfg(not(test))]\n{outer}\nmod a;\n#[cfg(test)]\n#[path = \"a.rs\"]\nmod b;");
        assert_eq!(found_in_here(&[("src/lib.rs", &by_build), ("src/a.rs", of_test)], Lint::DuplicatedAttributes), ["src/a.rs:2"]);
        // Only the attributes of the `mod` itself count.
        let files = [("src/lib.rs", "#[allow(dead_code)]\nmod o {\n#[path = \"a.rs\"]\nmod a;\n}"), ("src/o/a.rs", inner)];
        assert_eq!(found_in_here(&files, Lint::DuplicatedAttributes), NONE);
    }

    #[test]
    fn a_level_that_a_mod_and_its_file_both_set_in_no_one_build_is_not_found() {
        let of = |on_mod: &str, in_file: &str| {
            let lib = format!("#[{on_mod}]\nmod a;");
            let file = format!("#![{in_file}]");
            found_in_here(&[("src/lib.rs", &lib), ("src/a.rs", &file)], Lint::DuplicatedAttributes)
        };
        let (plain, test) = ("allow(dead_code)", "cfg_attr(test, allow(dead_code))");
        assert_eq!(of(test, plain), ["src/a.rs:1"]);
        assert_eq!(of(plain, test), ["src/a.rs:1"]);
        assert_eq!(of(test, "cfg_attr(not(test), allow(dead_code))"), NONE);
        // What a feature decides is left out, as within one file.
        assert_eq!(of("cfg_attr(feature = \"a\", allow(dead_code))", plain), NONE);
    }
}
