//! `unused_async` and `unused_async_trait_impl`: an `async fn` with no `.await` in it.
//!
//! clippy reports a free function after the crate's pass, unless a path anywhere in the crate names it without calling
//! it (`async_fns_as_value`); it has no exemption for an exported one. One that only its file can name is answered here;
//! one that another file may name is a [`Candidate`] that waits for the crate ([`named_as_values`]).

use super::super::{Sink, bare};
use super::mentions::Scan;
use super::{is_rewritten, is_stub};
use crate::gated::{Candidate, Via, When};
use crate::hidden::Hidden;
use crate::krate::Crate;
use crate::source::head_start;
use crate::texts::{Texts, Wanted};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

const MESSAGE: &str = "unused `async` for function with no await statements";

/// An `async fn` with a body that clippy looks at and no `.await` of its own in it, with the trait or `impl` it is in.
fn without_await(node: &SyntaxNode) -> Option<(ast::Fn, ast::BlockExpr, Option<SyntaxNode>)> {
    let function = ast::Fn::cast(node.clone())?;
    function.async_token()?;
    let body = function.body()?;
    let container = node.parent().filter(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST).and_then(|p| p.parent());
    // A provided method of a trait is skipped, and one of an impl of a trait has a lint of its own.
    let in_trait = container.as_ref().is_some_and(|c| c.kind() == SyntaxKind::TRAIT);
    (!in_trait && !is_rewritten(node) && !is_stub(&body) && !awaits(body.syntax())).then_some((function, body, container))
}

/// Run the lints on a function `node`.
pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some((function, body, container)) = without_await(node) else { return };
    let trait_impl = container.as_ref().and_then(|c| ast::Impl::cast(c.clone())).is_some_and(|i| i.trait_().is_some());
    let start = head_start(node);
    if !trait_impl && (container.is_some() || is_local_and_unnamed_as_a_value(&function)) {
        sink(Lint::UnusedAsync, node, start, MESSAGE.into());
    }
    // Inherent methods too: clippy's pass looks at every item of an impl.
    if container.as_ref().is_some_and(|c| c.kind() == SyntaxKind::IMPL) && tail_is_returned(&body) && !has_uninhabited_param(&function) {
        sink(Lint::UnusedAsyncTraitImpl, node, start, "unused `async` for async trait impl function with no `.await` statements".into());
    }
}

/// Is there an `.await` that is the function's own: not in a nested closure, item or `async` block? The tokens of a macro
/// are not read as code, so an `await` among them counts, wherever the macro puts it.
fn awaits(body: &SyntaxNode) -> bool {
    let mut stack = vec![body.clone()];
    while let Some(node) = stack.pop() {
        for child in crate::work::counted(node.children_with_tokens()) {
            match child {
                NodeOrToken::Token(t) => {
                    if t.kind() == SyntaxKind::AWAIT_KW {
                        return true;
                    }
                }
                NodeOrToken::Node(n) => match n.kind() {
                    SyntaxKind::AWAIT_EXPR => return true,
                    SyntaxKind::MACRO_CALL if may_await(&n) => return true,
                    SyntaxKind::CLOSURE_EXPR | SyntaxKind::FN | SyntaxKind::CONST | SyntaxKind::STATIC => {}
                    SyntaxKind::BLOCK_EXPR if ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some()) => {}
                    _ => stack.push(n),
                },
            }
        }
    }
    false
}

/// The macros of std's that write no `.await` and no `mod` of their own.
pub(super) const PLAIN: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "column",
    "compile_error",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "env",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "include",
    "include_bytes",
    "include_str",
    "line",
    "matches",
    "module_path",
    "option_env",
    "panic",
    "print",
    "println",
    "stringify",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Can the macro call `call` expand to an `.await`? clippy reads the expansion, where `tokio::select!`, `join!` and the like have
/// one that this can't see; only the macros of std's that are known to write none are left out.
fn may_await(call: &SyntaxNode) -> bool {
    let Some(path) = ast::MacroCall::cast(call.clone()).and_then(|c| c.path()) else { return true };
    let std_path = path.qualifier().is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "::std" | "::core"));
    let name = path.segment().and_then(|s| s.name_ref()).map(|n| bare(n.text()).to_string());
    !(std_path && name.is_some_and(|n| PLAIN.contains(&n.as_str())))
}

/// Does the body end in an expression, which `core::future::ready` would take?
fn tail_is_returned(body: &ast::BlockExpr) -> bool {
    body.tail_expr().is_some()
}

/// Is a parameter of a type that nothing has a value of: `!`, `Infallible`, an `enum` of the file with no variants? clippy
/// leaves such a function alone, as the future can never be polled.
fn has_uninhabited_param(function: &ast::Fn) -> bool {
    let Some(params) = function.param_list() else { return false };
    let empty_enums = &super::facts::of(function.syntax()).empty_enums;
    params.params().filter_map(|p| p.ty()).any(|ty| {
        let text = ty.syntax().text().to_string();
        let text = text.trim_start_matches(['&', ' ']).trim_start_matches("mut ").trim();
        text == "!"
            || text.rsplit("::").next().is_some_and(|last| {
                let last = last.split('<').next().unwrap_or_default().trim();
                last == "Infallible" || empty_enums.contains(last)
            })
    })
}

/// A free function: clippy says nothing when some path names it without calling it (`let f = name;`, `spawn(name)`, a
/// `use`), as its `async` may be needed for what that is passed to. This reads the file for such a path, and where another
/// file could have one it says no: a function that isn't private to the module, or a module with files of its own.
///
/// One that is named so only under a `cfg` waits for the crate, whose builds and features say which of them have the use.
fn is_local_and_unnamed_as_a_value(function: &ast::Fn) -> bool {
    let facts = super::facts::of(function.syntax());
    matches!(scope(function), Some((false, name)) if !facts.value_names.contains(&name) && !facts.indirect(function.syntax()).has(&name))
}

/// A free function's name, and whether a file other than its own may name it: it isn't private to a module of the file,
/// or the module has files of its own. A function in a block can be named in that block only.
fn scope(function: &ast::Fn) -> Option<(bool, String)> {
    let node = function.syntax();
    let name = function.name().map(|n| bare(n.text()).to_string())?;
    let scope = node.parent()?;
    match scope.kind() {
        SyntaxKind::STMT_LIST => Some((false, name)),
        SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST => {
            Some((function.visibility().is_some() || super::facts::of(node).out_of_line_scopes.contains(&scope.text_range()), name))
        }
        _ => None,
    }
}

/// May something beside what a macro's call writes name the free function `node`, which it has, as a value? `calls` are the one in the file and those in it,
/// each in what the one before writes. A file's own module may, where one is in the place of the call.
pub(crate) fn may_be_a_value_beside(node: &SyntaxNode, calls: &[SyntaxNode]) -> bool {
    let is_free = node.parent().is_some_and(|scope| scope.kind() != SyntaxKind::ASSOC_ITEM_LIST);
    let name = ast::Fn::cast(node.clone()).filter(|_| is_free).and_then(|f| f.name());
    name.is_some_and(|name| {
        let name = bare(name.text());
        // The first is in the file, and its facts are asked for with each function that a call writes.
        calls.iter().enumerate().any(|(i, call)| {
            let facts = if i == 0 { super::facts::of_file(call) } else { super::facts::of_apart(call, &calls[0]) };
            let scope = call.parent().map(|scope| scope.text_range()).filter(|scope| facts.out_of_line_scopes.contains(scope));
            let is_beside = |at: &TextRange| *at != call.text_range() && scope.is_some_and(|scope| scope.contains_range(*at));
            facts.out_of_line.iter().any(is_beside) || facts.value_names.contains(name) || facts.indirect(call).has(name)
        })
    })
}

/// The finding of a free function `item` that another file may name as a value, which waits for the crate: the crate's
/// pass reads every file of it, this one too, for a use of the name as a value. One that no other file can name is a finding of its
/// file's ([`check`]), which the crate's pass takes back when a macro that the file calls may name it.
pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    if item.kind() != SyntaxKind::FN {
        return;
    }
    let Some((function, _, None)) = without_await(item) else { return };
    let Some((mut elsewhere, name)) = scope(&function) else { return };
    if !elsewhere && !is_local_and_unnamed_as_a_value(&function) {
        let facts = super::facts::of(item);
        if facts.is_always_a_value(&name, item) || facts.indirect(item).has(&name) {
            return;
        }
        elsewhere = true;
    }
    out.push(Candidate {
        lint: Lint::UnusedAsync,
        node: item.clone(),
        start: head_start(item),
        message: MESSAGE.into(),
        when: When::Always,
        via: if elsewhere { Via::Unnamed(name) } else { Via::ByMacro(name) },
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: None,
        spare: true,
    });
}

/// The names that a crate's files may use as a value, and in which builds.
#[derive(Default)]
pub(crate) struct Values {
    /// Those with a use that every build has.
    always: HashSet<String>,
    /// The attributes that are around each other use, by the name: a build has it unless one of them leaves it out.
    under: HashMap<String, BTreeSet<Vec<String>>>,
}

impl Values {
    /// Adds what a file says, under the attributes `above` that are on its `mod`s.
    pub(crate) fn add(&mut self, scan: &Scan, above: &[String]) {
        if above.is_empty() {
            self.always.extend(scan.named.iter().cloned());
        } else {
            for name in &scan.named {
                self.under.entry(name.clone()).or_default().insert(above.to_vec());
            }
        }
        for (name, attributes) in &scan.under {
            self.under.entry(name.clone()).or_default().insert(above.iter().chain(attributes).cloned().collect());
        }
    }

    fn extend(&mut self, other: &Values) {
        self.always.extend(other.always.iter().cloned());
        for (name, uses) in &other.under {
            self.under.entry(name.clone()).or_default().extend(uses.iter().cloned());
        }
    }

    /// Whether a build may use `name` as a value.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.always.contains(name) || self.under.contains_key(name)
    }

    /// Whether the build with `cfg(test)`, or the one without it, as `test` says, may.
    pub(crate) fn has_in(&self, name: &str, test: bool, config: &Config) -> bool {
        let is_there = |uses: &BTreeSet<Vec<String>>| uses.iter().any(|on| !config.leaves_out(test, on.iter().map(String::as_str)));
        self.always.contains(name) || self.under.get(name).is_some_and(is_there)
    }
}

/// The names among `wanted`, of the crate's candidates ([`candidates`]), that some file of `krate` may use as a value, or
/// `None` when that can't be told: a `mod name;` has no file, a file it loads can't be read, is missing or is cut, or one has
/// an `include!`, whose file may name anything. `hidden` are the files that a macro may load ([`crate::hidden`]), which are
/// asked too ([`super::mentions::scan`]).
pub(crate) fn named_as_values(krate: &Crate<'_>, hidden: Option<Hidden>, texts: &Texts<'_>, wanted: &Wanted) -> Option<Values> {
    if krate.lacks_a_file(true) {
        return None;
    }
    let hidden = hidden?;
    // What is on the `mod`s that load each file, once for each way that it is loaded.
    let mut files: BTreeMap<&Path, BTreeSet<Vec<String>>> = BTreeMap::new();
    for module in &krate.modules {
        let (_, above) = krate.may_have(module);
        let test = module.attrs.test.then(|| "cfg(test)".to_string());
        let cfgs = module.attrs.cfg.iter().skip(above).map(|cfg| format!("cfg({cfg})"));
        files.entry(module.file).or_default().insert(test.into_iter().chain(cfgs).collect());
    }
    let mut named = Values::default();
    for (file, loads) in files {
        let scan = texts.scan(file, wanted).filter(|scan| !scan.includes)?;
        // The modules in the file have its own attributes and more.
        let is_least = |above: &&Vec<String>| !loads.iter().any(|other| other != *above && above.starts_with(other));
        for above in loads.iter().filter(is_least) {
            named.add(&scan, above);
        }
    }
    for beside in &hidden.beside {
        named.extend(texts.scan_all(beside, wanted).as_ref().as_ref()?);
    }
    Some(named)
}

/// Is `token` a name `name` that something may use as a value: any mention but a call of the path, and the function's own
/// name and what is called by that name as a method?
pub(super) fn is_value_use(token: &SyntaxToken, name: &str) -> bool {
    if token.kind() != SyntaxKind::IDENT || bare(token.text()) != name {
        return false;
    }
    let Some(parent) = token.parent() else { return false };
    match parent.kind() {
        SyntaxKind::NAME => !parent.parent().is_some_and(|d| ast::Fn::can_cast(d.kind())),
        SyntaxKind::NAME_REF => {
            let Some(grand) = parent.parent() else { return true };
            match grand.kind() {
                SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::FIELD_EXPR => false,
                SyntaxKind::PATH_SEGMENT => {
                    // The path is a callee when it is the whole of what the call's function is.
                    let path = grand.parent();
                    let is_last = path.as_ref().and_then(SyntaxNode::parent).is_none_or(|pp| pp.kind() != SyntaxKind::PATH);
                    let callee = path.as_ref().and_then(SyntaxNode::parent).filter(|e| e.kind() == SyntaxKind::PATH_EXPR);
                    let call = callee.as_ref().and_then(SyntaxNode::parent).filter(|c| c.kind() == SyntaxKind::CALL_EXPR);
                    !(is_last && call.is_some_and(|c| c.first_child() == callee))
                }
                _ => true,
            }
        }
        // In the tokens of a macro: a call is a name before `(` that no `.` goes before.
        SyntaxKind::TOKEN_TREE => {
            let next = std::iter::successors(token.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
            let before = std::iter::successors(token.prev_token(), SyntaxToken::prev_token).find(|t| !t.kind().is_trivia());
            let called = next.is_some_and(|t| t.kind() == SyntaxKind::L_PAREN);
            // `..f` is a range, whose two dots are two tokens.
            let in_range = |t: &SyntaxToken| t.prev_token().is_some_and(|b| b.kind() == SyntaxKind::DOT);
            let method_or_item = before.is_some_and(|t| (t.kind() == SyntaxKind::DOT && !in_range(&t)) || t.kind() == SyntaxKind::FN_KW);
            !(called || method_or_item)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::places;
    use crate::Lint;

    fn unused(text: &str) -> Vec<(u32, u32)> {
        places(Lint::UnusedAsync, text)
    }

    fn in_impl(text: &str) -> Vec<(u32, u32)> {
        places(Lint::UnusedAsyncTraitImpl, text)
    }

    #[test]
    fn an_async_fn_with_no_await_is_found() {
        assert_eq!(unused("async fn f() -> u8 { 4 }\n"), [(1, 1)]);
        assert_eq!(unused("\n#[inline]\n/// d\nasync fn f() {}\n"), [(4, 1)]);
        assert_eq!(unused("fn g() { async fn f() {} f(); }\n"), [(1, 10)]);
        assert_eq!(unused("struct S;\nimpl S {\n    pub async fn m(&self) {}\n}\n"), [(3, 5)]);
        assert_eq!(unused("struct S;\nimpl S {\n    async fn m() {}\n}\n"), [(3, 5)]);
    }

    #[test]
    fn an_await_of_the_function_s_own_is_not() {
        assert_eq!(unused("async fn f() { g().await; }\n").len(), 0);
        assert_eq!(unused("async fn f() { if a { g().await } }\n").len(), 0);
        assert_eq!(unused("async fn f() { let _ = (g().await, 1); }\n").len(), 0);
        assert_eq!(unused("async fn f() { m!(g().await); }\n").len(), 0);
        assert_eq!(unused("async fn f() { println!(\"{}\", g().await); }\n").len(), 0);
    }

    #[test]
    fn an_await_in_something_else_is_not_the_function_s() {
        assert_eq!(unused("async fn f() { let _ = async { g().await }; }\n").len(), 1);
        assert_eq!(unused("async fn f() { let _ = async move { g().await }; }\n").len(), 1);
        assert_eq!(unused("async fn f() { let _ = async || g().await; }\n").len(), 1);
        assert_eq!(unused("async fn f() { async fn h() { g().await } }\n").len(), 1);
        assert_eq!(unused("async fn f() { const C: u8 = { async { g().await }; 1 }; }\n").len(), 1);
    }

    #[test]
    fn a_trait_s_function_is_left_to_the_other_lint() {
        assert_eq!(unused("trait T { async fn f(&self) { 1 } }\n").len(), 0);
        assert_eq!(unused("trait T { async fn f(&self); }\nstruct S;\nimpl T for S { async fn f(&self) { 1 } }\n").len(), 0);
        assert_eq!(
            in_impl("trait T { async fn f(&self) -> u8; }\nstruct S;\nimpl T for S {\n    async fn f(&self) -> u8 { 1 }\n}\n"),
            [(4, 5)]
        );
    }

    #[test]
    fn a_stub_is_left_alone() {
        assert_eq!(unused("async fn f() { todo!() }\n").len(), 0);
        assert_eq!(unused("async fn f() { unimplemented!(); }\n").len(), 0);
        assert_eq!(unused("async fn f() { let _ = 1; std::todo!() }\n").len(), 0);
        assert_eq!(unused("async fn f() { todo!(); let _ = 1; }\n").len(), 1);
        assert_eq!(unused("async fn f() { let _ = todo!(); }\n").len(), 1);
    }

    #[test]
    fn a_function_named_as_a_value_is_left_alone() {
        assert_eq!(unused("async fn f() {}\nfn g() { spawn(f); }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { let h = f; }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nuse self::f as h;\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { spawn(m!(f)); }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { m!(f); }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { S { f }; }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { k(..f); }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { m!(..f); }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nfn g() { f(); self::f(); x.f(); S::f(); }\n").len(), 1);
        assert_eq!(unused("async fn f() {}\nfn g() { m!(f(1)); m!(x.f); }\n").len(), 1, "a call in a macro's tokens");
    }

    #[test]
    fn a_function_that_other_files_may_name_waits_for_the_crate() {
        // A file by itself is a crate: clippy has no exemption for what it exports.
        assert_eq!(unused("pub async fn f() {}\n"), [(1, 1)]);
        assert_eq!(unused("pub(crate) async fn f() {}\n"), [(1, 1)]);
        assert_eq!(unused("pub mod m {\n    pub async fn f() {}\n}\n"), [(2, 5)]);
        assert_eq!(unused("pub async fn f() {}\nfn g() { spawn(f); }\n").len(), 0);
        assert_eq!(unused("pub async fn f() {}\npub use self::f as h;\n").len(), 0);
        assert_eq!(unused("pub async fn f() {}\nfn g() { f(); }\n").len(), 1);
        assert_eq!(unused("#[allow(clippy::unused_async)]\npub async fn f() {}\n").len(), 0);
        assert_eq!(unused("pub async fn f() -> u8 { todo!() }\n").len(), 0);
        // A module that isn't there may name it.
        assert_eq!(unused("async fn f() {}\nmod other;\n").len(), 0);
        assert_eq!(unused("pub async fn f() {}\nmod other;\n").len(), 0);
        assert_eq!(unused("mod m { async fn f() {} mod other; }\n").len(), 0);
        assert_eq!(unused("mod m { async fn f() {} }\nmod other;\n").len(), 1);
    }

    #[test]
    fn a_function_named_as_a_value_in_another_file_is_left_alone() {
        let lib = "#![warn(clippy::unused_async)]\npub mod a;\nmod b;\npub async fn f() {}\npub async fn called() {}\n";
        let of = |b: &str| {
            crate::crate_lints::tests::found(
                &[("src/lib.rs", lib), ("src/a.rs", "pub async fn g() {}\n"), ("src/b.rs", b)],
                Lint::UnusedAsync,
            )
        };
        assert_eq!(of(""), ["src/a.rs:1", "src/lib.rs:4", "src/lib.rs:5"]);
        assert_eq!(of("fn h() { let _ = crate::called(); let _ = crate::a::g(); }\n"), ["src/a.rs:1", "src/lib.rs:4", "src/lib.rs:5"]);
        assert_eq!(of("fn h() { takes(crate::f); takes(crate::a::g); }\n"), ["src/lib.rs:5"]);
        assert_eq!(of("use crate::a::g as _;\nfn h() { m!(crate::f); }\n"), ["src/lib.rs:5"]);
        assert_eq!(of("fn h() { let _ = crate::a::g::<u8>; }\n"), ["src/lib.rs:4", "src/lib.rs:5"]);
        // A method has no such exemption: clippy's paths are those of free functions.
        assert_eq!(of("fn h() { let _ = S::f; }\n"), ["src/a.rs:1", "src/lib.rs:5"], "a word is a word");
        assert_eq!(of("include!(\"x.rs\");\n").len(), 0);
        assert_eq!(of("use std::include as inc;\nfn h() { inc!(\"x.rs\"); }\n").len(), 0);
        assert_eq!(of("fn h() { include ! (\"x.rs\"); }\n").len(), 0);
    }

    /// Each as clippy 1.100.1 has it (2026-12-24): a use counts in the builds that have it. The library is built with `cfg(test)` and
    /// without it, and either build may report the function.
    #[test]
    fn a_use_that_a_build_has_not_does_not_count_there() {
        let off = if cfg!(windows) { "unix" } else { "windows" };
        let here = if cfg!(windows) { "windows" } else { "unix" };
        let manifest = "[package]\nname = \"p\"\nedition = \"2021\"\n[features]\nx = []\n";
        let of = |files: &[(&str, &str)]| {
            crate::crate_lints::tests::found_here(&[&[("Cargo.toml", manifest)], files].concat(), Lint::UnusedAsync)
        };
        let ways = |cfg: &str| {
            let (warn, under) = ("#![warn(clippy::unused_async)]\n", format!("#[cfg({cfg})]\n"));
            [
                of(&[("src/lib.rs", &format!("{warn}async fn f() {{}}\n{under}pub fn g() {{ let _ = f; }}\n"))]),
                of(&[("src/lib.rs", &format!("{warn}pub async fn f() {{}}\n{under}pub fn g() {{ let _ = f; }}\n"))]),
                of(&[("src/lib.rs", &format!("{warn}pub async fn f() {{}}\npub fn g() {{ {under} let _ = f; }}\n"))]),
                of(&[
                    ("src/lib.rs", &format!("{warn}pub async fn f() {{}}\nmod a;\n")),
                    ("src/a.rs", &format!("{under}pub fn g() {{ let _ = crate::f; }}\n")),
                ]),
                of(&[
                    ("src/lib.rs", &format!("{warn}pub async fn f() {{}}\nmod a;\n")),
                    ("src/a.rs", &format!("#!{}pub fn g() {{ let _ = crate::f; }}\n", &under[1..])),
                ]),
                of(&[
                    ("src/lib.rs", &format!("{warn}pub async fn f() {{}}\n{under}mod a;\n")),
                    ("src/a.rs", "pub fn g() { let _ = crate::f; }\n"),
                ]),
            ]
        };
        for cfg in ["any()", off, "test", "not(test)", "docsrs", "feature = \"x\"", &format!("all(test, {off})")] {
            assert!(ways(cfg).iter().all(|found| found == &["src/lib.rs:2"]), "{cfg}: {:?}", ways(cfg));
        }
        for cfg in ["all()", here, "any(test, not(test))", "not(feature = \"x\")", "debug_assertions"] {
            assert!(ways(cfg).iter().all(Vec::is_empty), "{cfg}: {:?}", ways(cfg));
        }
        let lib = |text: &str| of(&[("src/lib.rs", &format!("#![warn(clippy::unused_async)]\n{text}"))]);
        assert_eq!(lib("pub async fn f() {}\n#[test]\nfn t() { let _ = f; }\n"), ["src/lib.rs:2"]);
        // One use in a build is enough, whatever the others are under, and what only a test build has is only used there.
        assert_eq!(lib(&format!("pub async fn f() {{}}\n#[cfg({off})]\nfn g() {{ let _ = f; }}\nfn h() {{ let _ = f; }}\n")), [""; 0]);
        assert_eq!(lib("pub async fn f() {}\n#[cfg(test)]\nfn g() { let _ = f; }\n#[cfg(not(test))]\nfn h() { let _ = f; }\n"), [""; 0]);
        assert_eq!(lib("#[cfg(test)]\nmod tests {\n    async fn f() {}\n    #[test]\n    fn t() { let _ = f; }\n}\n"), [""; 0]);
        // A build script may turn anything on but the target.
        let script = |cfg: &str| {
            let text = format!("#![warn(clippy::unused_async)]\npub async fn f() {{}}\n#[cfg({cfg})]\nfn g() {{ let _ = f; }}\n");
            of(&[("build.rs", "fn main() {}\n"), ("src/lib.rs", &text)])
        };
        assert_eq!((script("has_x"), script("feature = \"x\""), script(off)), (vec![], vec![], vec!["src/lib.rs:2".to_string()]));
    }

    #[test]
    fn a_module_that_a_macro_declares_is_read_too() {
        // As tokio's `cfg_rt! { pub mod runtime; }` and `cfg_if! { mod unix; }`: the crate's walk doesn't load the file.
        let lib = "#![warn(clippy::unused_async)]\nmacro_rules! cfg_rt { ($($i:item)*) => { $( #[cfg(all())] $i )* } }\n\
                   cfg_rt! { pub mod rt; }\npub async fn named() {}\npub mod inline { pub async fn named_too() {} }\n\
                   async fn private_named() {}\nasync fn private() {}\npub async fn exported() {}\n";
        let rt = "pub fn h() { crate::spawn(crate::named); crate::spawn(crate::inline::named_too); crate::spawn(crate::private_named); }\n";
        let of = |files: &[(&str, &str)]| crate::crate_lints::tests::found(&[&[("src/lib.rs", lib)], files].concat(), Lint::UnusedAsync);
        assert_eq!(of(&[("src/rt.rs", rt)]), ["src/lib.rs:7", "src/lib.rs:8"]);
        assert_eq!(of(&[("src/rt/mod.rs", rt)]), ["src/lib.rs:7", "src/lib.rs:8"]);
        // Where it can't be read, or loads files of its own, nothing is told.
        assert_eq!(of(&[]), [""; 0]);
        assert_eq!(of(&[("src/rt.rs", &format!("{rt}include!(\"x.rs\");\n"))]), [""; 0]);
        // A file that the hidden one loads is hidden too.
        let deeper = [("src/rt.rs", "mod deeper;\n"), ("src/rt/deeper.rs", rt)];
        assert_eq!(of(&deeper), ["src/lib.rs:7", "src/lib.rs:8"]);
        // The program loads both as any module, which says nothing of the library.
        assert_eq!(of(&[deeper[0], deeper[1], ("src/main.rs", "mod rt;\nfn main() {}\n")]), ["src/lib.rs:7", "src/lib.rs:8"]);
        let at = |text: &str| crate::crate_lints::tests::found(&[("src/lib.rs", text), ("src/rt.rs", rt)], Lint::UnusedAsync);
        assert_eq!(at("#![warn(clippy::unused_async)]\nm! { #[path = \"rt.rs\"] mod other; }\npub async fn f() {}\n"), [""; 0]);
        assert_eq!(
            at(
                "#![warn(clippy::unused_async)]\nmacro_rules! m { ($p:literal) => { #[path = $p] mod x; } }\nm!(\"rt.rs\");\npub async fn f() {}\n"
            ),
            [""; 0]
        );
    }

    #[test]
    fn a_module_that_a_macro_names_is_read_however_the_macro_writes_it() {
        // #88: each of these loads `src/rt.rs`, as real clippy 1.100.1 agrees.
        let macros = [
            "macro_rules! m { ($n:ident) => { mod $n; } }\nm!(rt);\n",
            "macro_rules! m { ($n:ident $s:tt) => { mod $n $s } }\nm!(rt ;);\n",
            "macro_rules! m { ($k:tt $n:ident) => { $k $n; } }\nm!(mod rt);\n",
            "macro_rules! m { ($($t:tt)*) => { $($t)* ; } }\nm!(mod rt);\n",
            "\nother_crate::m!(rt);\n",
            "\nautomod::dir!(\"src\");\n",
        ];
        for m in macros {
            let lib =
                format!("#![warn(clippy::unused_async)]\n{m}pub async fn named() {{}}\nasync fn private() {{}}\npub async fn f() {{}}\n");
            let rt = "pub fn h() { takes(crate::named); takes(crate::private); }\n";
            assert_eq!(
                crate::crate_lints::tests::found(&[("src/lib.rs", &lib), ("src/rt.rs", rt)], Lint::UnusedAsync),
                ["src/lib.rs:6"],
                "{m}"
            );
        }
    }

    #[test]
    fn a_function_that_a_string_of_an_attribute_or_a_pasted_name_names_is_left_alone() {
        // As real clippy 1.100.1 has it, with a macro that passes the function on (2026-12-22).
        let given = [
            "#[route(fallback = \"f_a\")]\nfn g() {}\n",
            "#[route(fallback = \"self::f_a\")]\nfn g() {}\n",
            "paste! { fn g() { spawn([<f_ $x>]); } }\n",
        ];
        let not = [
            "fn g() { log(\"f_a\"); let x = \"f_a\"; }\n",
            "#[command(name = \"f_a\")]\nfn g() {}\n",
            "paste! { fn g() { [<f_ $x>](); } }\n",
        ];
        for (texts, found) in [(given, 0), (not, 1)] {
            for text in texts {
                assert_eq!(unused(&format!("async fn f_a() {{}}\n{text}")).len(), found, "{text}");
                assert_eq!(unused(&format!("pub async fn f_a() {{}}\n{text}")).len(), found, "pub, {text}");
            }
        }
    }

    #[test]
    fn a_private_function_beside_a_macro_of_another_file_waits_for_the_crate() {
        let lib = "#![warn(clippy::unused_async)]\nmacro_rules! m { ($n:ident) => { mod $n; } }\npub mod a;\n";
        let a = "m!(rt);\nasync fn named() {}\nasync fn f() {}\n";
        let files = [("src/lib.rs", lib), ("src/a.rs", a), ("src/a/rt.rs", "pub fn h() { takes(super::named); }\n")];
        assert_eq!(crate::crate_lints::tests::found(&files, Lint::UnusedAsync), ["src/a.rs:3"]);
    }

    #[test]
    fn a_private_function_beside_a_module_that_a_macro_declares_waits_for_the_crate() {
        assert_eq!(unused("async fn f() {}\ncfg_if! { if #[cfg(unix)] { mod unix; } }\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nmacro_rules! m { ($n:ident) => { mod $n; } }\nm!(other);\n").len(), 0);
        assert_eq!(unused("async fn f() {}\nm! { mod inline {} }\n").len(), 1);
        let lib = "#![warn(clippy::unused_async)]\nhide! { mod hidden; }\nasync fn named() {}\nasync fn not_named() {}\n";
        let files = [("src/lib.rs", lib), ("src/hidden.rs", "fn h() { takes(crate::named); }\n")];
        assert_eq!(crate::crate_lints::tests::found(&files, Lint::UnusedAsync), ["src/lib.rs:4"]);
    }

    #[test]
    fn a_crate_with_a_file_that_is_not_there_is_silent() {
        let lib = "#![warn(clippy::unused_async)]\nmod gone;\npub async fn f() {}\n";
        assert_eq!(crate::crate_lints::tests::found(&[("src/lib.rs", lib)], Lint::UnusedAsync), [""; 0]);
    }

    #[test]
    fn a_macro_that_may_await_leaves_the_function_alone() {
        // clippy reads the expansion: `tokio::select!` and `join!` poll with an `.await` that the call doesn't show.
        assert_eq!(unused("async fn f() { tokio::select! { _ = g() => {} } }\n").len(), 0);
        assert_eq!(unused("async fn f() { futures::join!(a, b); }\n").len(), 0);
        assert_eq!(unused("async fn f() { my_macro!(a); }\n").len(), 0);
        assert_eq!(unused("async fn f() { println!(\"x\"); assert!(true); }\n").len(), 1);
        assert_eq!(unused("async fn f() { std::println!(\"x\"); }\n").len(), 1);
    }

    #[test]
    fn a_method_may_be_public() {
        assert_eq!(unused("struct S;\nimpl S { pub async fn m(&self) {} }\n").len(), 1);
    }

    #[test]
    fn a_rewriting_attribute_leaves_it_alone() {
        assert_eq!(unused("#[tokio::main]\nasync fn main() {}\n").len(), 0);
        assert_eq!(unused("#[async_trait]\nimpl T for S { async fn f(&self) -> u8 { 1 } }\n").len(), 0);
        assert_eq!(in_impl("#[async_trait]\nimpl T for S { async fn f(&self) -> u8 { 1 } }\n").len(), 0);
        assert_eq!(unused("#[get(\"/\")]\nasync fn f() {}\n").len(), 0);
        assert_eq!(unused("#[inline]\n#[allow(dead_code)]\n#[cfg_attr(test, inline)]\nasync fn f() {}\n").len(), 1);
        assert_eq!(unused("#[cfg_attr(test, tokio::test)]\nasync fn f() {}\n").len(), 0);
    }

    #[test]
    fn the_impl_lint_needs_a_tail_expression_and_inhabited_parameters() {
        let imp =
            |sig: &str, body: &str| in_impl(&format!("enum E {{}}\nstruct S;\nimpl T for S {{\n    async fn f({sig}) -> u8 {body}\n}}\n"));
        assert_eq!(imp("&self", "{ 1 }").len(), 1);
        assert_eq!(imp("&self", "{ g(); }").len(), 0);
        assert_eq!(imp("&self", "{ return 1; }").len(), 0);
        assert_eq!(imp("&self", "{ g().await }").len(), 0);
        assert_eq!(imp("&self, x: !", "{ 1 }").len(), 0);
        assert_eq!(imp("&self, x: &E", "{ 1 }").len(), 0);
        assert_eq!(imp("&self, x: std::convert::Infallible", "{ 1 }").len(), 0);
        assert_eq!(imp("&self, x: u8", "{ 1 }").len(), 1);
        assert_eq!(imp("&self", "{ todo!() }").len(), 0);
    }

    #[test]
    fn an_inherent_method_has_both_lints() {
        let text = "struct S;\nimpl S {\n    async fn f(&self) -> u8 { 1 }\n}\n";
        assert_eq!(unused(text), [(3, 5)]);
        assert_eq!(in_impl(text), [(3, 5)]);
    }

    #[test]
    fn a_level_on_the_function_or_around_it_applies() {
        assert_eq!(unused("#[allow(clippy::unused_async)]\nasync fn f() {}\n").len(), 0);
        assert_eq!(unused("#[allow(clippy::pedantic)]\nmod m { async fn f() {} }\n").len(), 0);
        assert_eq!(in_impl("#[allow(clippy::unused_async_trait_impl)]\nimpl T for S { async fn f(&self) -> u8 { 1 } }\n").len(), 0);
    }
}
