//! The re-check misses nothing: over random edits it gives what a full pass on a new database gives.
//!
//! The workspace has two crates and a file both include. Each `@name@` in it is a slot with a few texts, and an edit
//! gives one slot another text: bodies, signatures, impls, associated types, imports, macros, attributes, constants,
//! code that doesn't parse. After every edit the engine that saw all edits so far must report what a new one does.

use std::cell::Cell;

use ide_db::RootDatabase;
use ra_ap_ide_db as ide_db;
use ra_ap_test_fixture::ChangeFixture;
use ra_ap_vfs::FileId;
use tear_pbt::prelude::*;
use tear_pbt::property;

use hir_def::DefWithBodyId;
use hir_def::expr_store::Body;
use hir_ty::InferenceResult;
use ra_ap_hir_def as hir_def;
use ra_ap_hir_ty as hir_ty;

use super::{Engine, Finding, candidates, crate_bodies};

const CORE: &str = include_str!("core.rs.txt");

/// Path, the crate it is the root of, and the text.
const FILES: [(&str, &str, &str); 6] = [
    (
        "/base/lib.rs",
        "crate:base cfg:test",
        "@crate_allow@
#[macro_use] mod macros;
@mod_allow@
pub mod a;
pub mod b;
#[path = \"../shared/common.rs\"]
pub mod common;
pub struct Local;
pub type Chosen = @chosen@;
impl Local { pub fn get(&self) -> Chosen { loop {} } }
",
    ),
    (
        "/base/macros.rs",
        "",
        "#[macro_export]
macro_rules! run { ($e:expr) => { @run@ }; }
macro_rules! declare { ($n:ident) => { pub fn $n() -> @declare@ { loop {} } }; }
",
    ),
    (
        "/base/a.rs",
        "",
        "use crate::b::Show;
fn send<T: Send>(_: T) {}
pub fn above() { send(hidden()); send(later()); It.next().unwrap(); It.next(); }
pub async fn later() -> u8 { @later@ }
pub struct E;
@guard_attr@
pub struct Guard;
pub enum Never { @never@ }
pub struct It;
pub struct Other;
@make_attr@
pub fn make() -> @make@ { @make_body@ }
impl Iterator for It { type Item = @item@; fn next(&mut self) -> Option<@item@> { loop {} } }
@show_impl@
pub const fn helper() -> usize { @helper@ }
pub const N: usize = @n@;
pub fn many() -> [Guard; N] { loop {} }
pub fn hidden() -> impl Show { @hidden@ }
pub fn host() { @host@ }
pub fn fails() -> Result<u8, Never> { loop {} }
declare!(declared);
",
    ),
    (
        "/base/b.rs",
        "",
        "@import@
use crate::a::{It, Other, Guard, many, hidden};
@show_attr@
pub trait Show { @shown_attr@ fn shown(&self) -> u8 { 0 } fn both(&self) -> Option<u8> { None } }
pub trait Loud { type Out; fn loud(&self) -> Self::Out; }
impl<T: @loud_bound@> Loud for T { type Out = @out@; fn loud(&self) -> @out@ { loop {} } }
pub fn first() { @body@ }
pub fn items() { let mut it = It; it.next().unwrap(); it.next().unwrap().unwrap(); }
pub fn second() { make(); It.shown(); Other.loud(); It.loud().unwrap(); many(); hidden(); }
pub fn loops() { loop { It.next().unwrap(); Other.shown(); } }
",
    ),
    (
        "/app/main.rs",
        "crate:app deps:base cfg:test",
        "use base::{run, a::{It, Other, make, fails, declared, hidden}, b::{Show, Loud}};
#[path = \"../shared/common.rs\"]
mod common;
pub struct Local;
impl Local { pub fn get(&self) -> @app_get@ { loop {} } }
fn main() { run!(make()); run!(It.shown()); declared(); @app_body@ }
fn same_goals() { let mut it = It; it.next().unwrap(); it.next().unwrap().unwrap(); It.loud(); Other.loud(); Other.loud().unwrap(); }
fn others() { fails().unwrap(); fails(); hidden().shown(); hidden().loud(); base::Local.get().unwrap(); }
fn local_fn() { let f = make; f(); (f)(); let c = || { make(); 1u8 }; c(); }
",
    ),
    (
        "/shared/common.rs",
        "",
        "use super::Local;
@common_allow@
pub fn shared() { Local.get(); Local.get().unwrap(); @common_body@ }
",
    ),
];

const SLOTS: [(&str, &[&str]); 27] = [
    ("helper", &["1", "0", "2 - 2", "let x: Option<usize> = None; x.unwrap()"]),
    ("later", &["loop {}", "It.next(); 1", "let x = It.next(); x.unwrap(); loop {}"]),
    ("crate_allow", &["", "#![allow(clippy::unwrap_used)]", "#![cfg_attr(test, allow(unused_must_use))]"]),
    ("mod_allow", &["", "#[allow(unused_must_use)]", "// a comment\n"]),
    ("chosen", &["Option<u8>", "Result<u8, a::E>", "u8", "a::Guard"]),
    ("run", &["{ $e; }", "{ let _ = $e; }", "{ $e.unwrap(); }", "$e"]),
    ("declare", &["u8", "Result<u8, u8>", "$crate::a::Guard"]),
    ("guard_attr", &["", "#[must_use]"]),
    ("never", &["", "A"]),
    ("make_attr", &["", "#[must_use]"]),
    ("make", &["Option<u8>", "Result<u8, E>", "u8", "Guard", "[Guard; 2]", "(u8, Guard)"]),
    (
        "make_body",
        &["loop {}", "let x: Option<u8> = None; x.unwrap(); loop {}", "fn inner() -> Result<u8, u8> { loop {} } inner(); loop {}"],
    ),
    ("item", &["Option<u8>", "Result<u8, E>", "u8", "Guard"]),
    (
        "show_impl",
        &[
            "impl Show for It {}",
            "impl Show for Other {}",
            "impl Show for It {} impl Show for Other {}",
            "impl Show for It { fn shown(&self) -> u8 { 1 } } impl Show for Other {}",
            "",
        ],
    ),
    ("n", &["0", "1", "helper()", "{ let x: Option<usize> = None; x.unwrap() }"]),
    ("hidden", &["It", "Other", "loop {}", "It.next(); It"]),
    (
        "host",
        &[
            "",
            "impl Show for Guard {} Guard.shown();",
            "impl Iterator for Other { type Item = u8; fn next(&mut self) -> Option<u8> { None } }",
            "Guard.both().unwrap()",
        ],
    ),
    (
        "import",
        &["use crate::a::make;", "use crate::common::shared as make;", "use crate::a::*;", "", "fn make() -> Result<u8, u8> { loop {} }"],
    ),
    ("show_attr", &["", "#[must_use]"]),
    ("shown_attr", &["", "#[must_use]"]),
    ("loud_bound", &["Show", "Send", "Copy", "?Sized"]),
    ("out", &["Option<u8>", "Result<u8, u8>", "u8", "T"]),
    (
        "body",
        &[
            "",
            "let x: Option<u8> = None; x.unwrap(); make();",
            "\n\n1 == 2; !true; &1;",
            "let (",
            "#[allow(clippy::unwrap_used)] { Some(1).unwrap(); } Some(1).unwrap();",
        ],
    ),
    ("app_get", &["Option<u8>", "Result<u8, u8>", "u8"]),
    ("app_body", &["", "make().unwrap();", "Ok::<u8, u8>(1).unwrap_err();", "fn f() { make(); } f();", "run!(run!(make()));"]),
    ("common_allow", &["", "#[expect(clippy::unwrap_used)]", "#[cfg(nothing)]", "/* moved */ "]),
    ("common_body", &["", "Local.get().unwrap().unwrap();", "Local.get(); \n Local.get();"]),
];

type Choices = Vec<usize>;

/// The files' texts, in `FILES`' order.
fn render(choices: &Choices) -> Vec<String> {
    let fill = |text: &str| {
        SLOTS
            .iter()
            .zip(choices)
            .fold(text.to_owned(), |text, ((name, texts), &c)| text.replace(&format!("@{name}@"), texts[c % texts.len()]))
    };
    FILES.iter().map(|(_, _, text)| fill(text)).collect()
}

fn engine(texts: &[String], threads: usize) -> Engine {
    let files: Vec<_> = FILES.iter().zip(texts).map(|((path, meta, _), text)| (*path, *meta, text.as_str())).collect();
    load(&files, threads)
}

fn load(workspace: &[(&str, &str, &str)], threads: usize) -> Engine {
    let mut fixture = String::from("//- minicore: all\n");
    for (path, meta, text) in workspace {
        fixture += &format!("//- {path} {meta}\n{text}\n");
    }
    let parsed = ChangeFixture::parse_with_proc_macros(&fixture, CORE, Vec::new());
    let mut db = RootDatabase::default();
    parsed.change.apply(&mut db);
    let names = workspace.iter().zip(&parsed.files).map(|((path, ..), id)| (id.file_id(), (*path).to_owned()));
    let mut engine = Engine::new(db, names, threads);
    // The fixture reader trims what it reads; an edit gives whole texts.
    engine.change((0..).map(FileId::from_raw).zip(workspace.iter().map(|(.., text)| (*text).to_owned())));
    engine
}

/// The type of every expression in every body and what each method call resolves to, as text. It tells more than the
/// findings: what an edit outdated counts here even where no lint reads it.
fn types(engine: &Engine) -> Vec<String> {
    fn of(db: &RootDatabase, def: DefWithBodyId, out: &mut Vec<String>) {
        let infer = InferenceResult::of(db, def);
        let of_expr = |(id, _)| format!("{:?} {:?}", infer.expr_ty(id), infer.method_resolution(id).map(|(f, _)| f));
        out.push(numbered(&Body::of(db, def).exprs().map(of_expr).collect::<Vec<_>>().join("; ")));
        candidates(db, def).nested.iter().for_each(|&def| of(db, def, out));
    }
    // Sorted per crate root: two databases can have the crates, and the items of a module, in another order.
    let bodies = engine.each(&engine.crates(), |db, krate, out| {
        let root = krate.data(db).root_file_id;
        out.extend(crate_bodies(db, krate).iter().map(|&def| (root, def)));
    });
    let mut all = engine.each(&bodies, |db, (root, def), out| {
        let mut types = Vec::new();
        of(db, def, &mut types);
        out.push((root, types.join(" | ")));
    });
    all.sort();
    all.into_iter().map(|(root, types)| format!("{root:?}: {types}")).collect()
}

/// The text with each database id, which depends on all that the database ever saw, as the place of its first use.
fn numbered(types: &str) -> String {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = String::new();
    for (n, part) in types.split("Id(").enumerate() {
        let digits = part.find(')').filter(|&at| part[..at].bytes().all(|c| c.is_ascii_hexdigit())).unwrap_or(0);
        let (id, rest) = part.split_at(if n == 0 { 0 } else { digits });
        if !id.is_empty() {
            let at = seen.iter().position(|s| *s == id).unwrap_or(seen.len());
            if at == seen.len() {
                seen.push(id);
            }
            out += &format!("#{at}");
        }
        out += rest;
    }
    out
}

fn files(texts: &[String]) -> Vec<(FileId, String)> {
    (0..).map(FileId::from_raw).zip(texts.iter().cloned()).collect()
}

fn scratch(texts: &[String]) -> std::collections::BTreeSet<Finding> {
    engine(texts, 1).check()
}

fn lines(found: &std::collections::BTreeSet<Finding>) -> Vec<String> {
    found.iter().map(|(file, line, col, lint, message)| format!("{file}:{line}:{col} {lint} {message}")).collect()
}

#[test]
fn the_workspace_has_findings_of_both_lints() {
    let texts = render(&vec![0; SLOTS.len()]);
    let found = lines(&scratch(&texts));
    assert!(found.iter().any(|f| f.contains("clippy::unwrap_used")), "{found:#?}");
    assert!(found.iter().any(|f| f.contains("unused_must_use")), "{found:#?}");
}

/// `shared/common.rs` calls `super::Local::get`, which returns an `Option` in one crate and a `Result` in the other. One
/// crate's answer is not the other's.
#[test]
fn a_file_two_crates_include_is_linted_in_both() {
    let slot = |slot: &str| SLOTS.iter().position(|(name, _)| *name == slot).expect("a slot");
    let mut choices = vec![0; SLOTS.len()];
    let found = |choices: &Choices| {
        let all = lines(&scratch(&render(choices)));
        all.into_iter().filter(|f| f.starts_with("/shared/")).collect::<Vec<_>>()
    };
    let option = "/shared/common.rs:3:32 clippy::unwrap_used used `unwrap()` on an `Option` value";
    let result = "/shared/common.rs:3:32 clippy::unwrap_used used `unwrap()` on a `Result` value";
    let dropped = "/shared/common.rs:3:19 unused_must_use unused `Result` that must be used";
    assert_eq!(found(&choices), [option]);
    choices[slot("app_get")] = 1;
    assert_eq!(found(&choices), [dropped, result, option]);
    choices[slot("app_get")] = 0;
    choices[slot("chosen")] = 1;
    assert_eq!(found(&choices), [dropped, result, option]);
}

/// What every edit is checked for. Returns how many edits changed the findings.
fn incremental_is_full(start: &Choices, edits: &[(usize, usize)], threads: usize) -> Result<usize, String> {
    let mut choices = start.clone();
    let mut texts = render(&choices);
    let mut warm = engine(&texts, threads);
    let mut before = warm.check();
    let mut changed = 0;
    for (n, &(slot, to)) in edits.iter().enumerate() {
        choices[slot] = to;
        let new = render(&choices);
        let edited = files(&new).into_iter().zip(&texts).filter(|((_, new), old)| new != *old).map(|(f, _)| f);
        warm.change(edited.collect::<Vec<_>>());
        texts = new;
        let fresh = engine(&texts, 1);
        let (incremental, full) = (warm.check(), fresh.check());
        if incremental != full {
            let missed: Vec<_> = lines(&full.difference(&incremental).cloned().collect());
            let stale: Vec<_> = lines(&incremental.difference(&full).cloned().collect());
            let (name, to) = (SLOTS[slot].0, SLOTS[slot].1[to % SLOTS[slot].1.len()]);
            return Err(format!("edit {n}, {name} = {to:?}: missed {missed:#?}, stale {stale:#?}"));
        }
        let (incremental_types, full_types) = (types(&warm), types(&fresh));
        if let Some((a, b)) = incremental_types.iter().zip(&full_types).find(|(a, b)| a != b) {
            return Err(format!("edit {n}, {} = {to}: a body's types are\n{a}\nand not\n{b}", SLOTS[slot].0));
        }
        changed += usize::from(incremental != before);
        before = incremental;
    }
    Ok(changed)
}

/// Found by the property below, with rust-analyzer's solver cache kept between bodies: `It`'s `Item` was normalized for
/// one body, the next ones got it from the cache, and an edit to it left those with the old type.
#[test]
fn an_associated_type_reaches_every_body_that_normalizes_it() {
    let item = SLOTS.iter().position(|(name, _)| *name == "item").expect("a slot");
    let start = vec![0; SLOTS.len()];
    assert_eq!(incremental_is_full(&start, &[(item, 1), (item, 0), (item, 1)], 1), Ok(3));
}

/// Found by a review: `above` checks that what `hidden` and `later` return is `Send`, so it infers them inside its own
/// inference, and gets `It`'s `Item` from the solver cache they filled. Nothing records that `above` depends on it.
#[test]
fn an_associated_type_reaches_a_body_that_infers_another_first() {
    let slot = |slot: &str| SLOTS.iter().position(|(name, _)| *name == slot).expect("a slot");
    for (name, to) in [("hidden", 3), ("later", 1)] {
        let mut start = vec![0; SLOTS.len()];
        start[slot(name)] = to;
        for threads in [1, 3] {
            assert_eq!(incremental_is_full(&start, &[(slot("item"), 1), (slot("item"), 0), (slot("item"), 1)], threads), Ok(3), "{name}");
        }
    }
}

#[test]
fn a_recheck_gives_what_a_full_pass_gives() {
    let (edits_run, edits_seen) = (Cell::new(0), Cell::new(0));
    let start = gens::vec(gens::usize_range(0..=5), SLOTS.len()..=SLOTS.len());
    let edits = gens::vec(gens::tuple((gens::usize_range(0..=SLOTS.len() - 1), gens::usize_range(0..=5))), 1..=8);
    let threads = gens::usize_range(1..=3);
    property((start, edits, threads), |_cx, (start, edits, threads): (Choices, Vec<(usize, usize)>, usize)| {
        match incremental_is_full(&start, &edits, threads) {
            Ok(changed) => {
                edits_run.set(edits_run.get() + edits.len());
                edits_seen.set(edits_seen.get() + changed);
            }
            Err(e) => prop_assert!(false, "{e}"),
        }
    })
    .runs(std::env::var("NAGZ_HIR_RUNS").map_or(100, |n| n.parse().expect("a number of runs")))
    .failure_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/target/tear-failures"))
    .slow_case_ms(None)
    .total_generation_timeout_ms(None)
    .check();
    println!("{} edits, {} of them changed the findings", edits_run.get(), edits_seen.get());
    assert!(edits_seen.get() >= 50, "only {} of {} edits changed the findings", edits_seen.get(), edits_run.get());
}

/// Edits by hand, there and back. Every one must give what a new engine gives.
#[test]
fn each_edit_gives_what_a_new_database_gives() {
    const REST: &str = "
fn send<T: Send>(_: T) {}
struct It;
impl Iterator for It { type Item = u8; fn next(&mut self) -> Option<u8> { loop {} } }
trait Show { type Out; fn show() -> Self::Out; }
";
    #[rustfmt::skip]
    let cases = [
        ("a statement", "fn f() { }", "fn f() { Some(1u8).unwrap(); }"),
        ("broken code", "fn f() { }", "fn f() { let ( }"),
        ("a method's body", "impl It { fn f() { } }", "impl It { fn f() { Some(1u8).unwrap(); } }"),
        ("a closing brace", "fn f() { }", "fn f() { } fn g() { }"),
        ("a name", "fn f() { }", "fn g() { }"),
        ("a constant's value", "const N: u8 = { 1 };", "const N: u8 = { 2 };"),
        ("a const fn", "const fn f() -> usize { 1 } const N: [u8; f()] = [1];", "const fn f() -> usize { 2 } const N: [u8; f()] = [1];"),
        ("an async fn's body", "async fn f() { } fn g() { send(f()) }", "async fn f() { It.next().unwrap(); } fn g() { send(f()) }"),
        ("another hidden type", "fn f() -> impl Sized { 1u8 }", "fn f() -> impl Sized { It }"),
        ("the same hidden type", "fn f() -> impl Sized { 1u8 }", "fn f() -> impl Sized { It.next(); 1u8 }"),
        ("a moved closure", "fn f() -> impl Sized { || 1u8 }", "fn f() -> impl Sized { It.next(); || 1u8 }"),
        ("what a closure holds", "fn f() -> impl Sized { let x = 1u8; move || { x; } }", "fn f() -> impl Sized { let x = It; move || { x; } }"),
        ("a length in a hidden type", "fn f() -> impl Sized { [1u8; { 1 + 1 }] }", "fn f() -> impl Sized { [1u8; { 1 + 2 }] }"),
        ("an impl in a body", "fn f() { }", "fn f() { impl Show for It { type Out = u8; fn show() -> u8 { 1 } } }"),
        ("in an impl in a body", "fn f() { impl It { fn a() { } } }", "fn f() { impl It { fn a() { It.next(); } } }"),
        ("an attribute of the function", "fn f() { }", "fn f() { #![cfg(nothing)] }"),
        ("an associated type's hidden type", "impl Show for It { type Out = impl Sized; fn show() -> Self::Out { 1u8 } }",
            "impl Show for It { type Out = impl Sized; fn show() -> Self::Out { It } }"),
        ("a function in a macro call", "macro_rules! m { ($($t:tt)*) => { $($t)* } } m! { fn f() { } }",
            "macro_rules! m { ($($t:tt)*) => { $($t)* } } m! { fn f() { It.next(); } }"),
        ("a function no one compiles", "#[cfg(nothing)] fn f() { }", "#[cfg(nothing)] fn f() { It.next(); }"),
        ("a comment outside", "fn f() { }", "// new\nfn f() { }"),
        ("a type that a constant's inference asked for first",
            "struct G; impl Show for G { type Out = u8; fn show() -> u8 { 1 } } fn outer() { let _a: [u8; K] = [1u8]; G::show(); } const K: usize = { G::show(); 1 };",
            "struct G; impl Show for G { type Out = Result<u8, u8>; fn show() -> Result<u8, u8> { Ok(1) } } fn outer() { let _a: [u8; K] = [1u8]; G::show(); } const K: usize = { G::show(); 1 };"),
        ("a type that a future's check asked for first", "fn start() { send(work()); Next.next().unwrap(); } async fn work() { Next.next(); } struct Next; impl Iterator for Next { type Item = u8; fn next(&mut self) -> Option<Self::Item> { None } }",
            "fn start() { send(work()); Next.next().unwrap(); } async fn work() { Next.next(); } struct Next; impl Iterator for Next { type Item = Result<u8, u8>; fn next(&mut self) -> Option<Self::Item> { None } }"),
    ];
    for (what, old, new) in cases {
        let [old, new] = [old, new].map(|text| format!("{REST}{text}\n"));
        let mut warm = load(&[("/main.rs", "crate:main", &old)], 1);
        warm.check();
        for (text, way) in [(&new, "there"), (&old, "and back")] {
            warm.change([(FileId::from_raw(0), text.clone())]);
            assert_eq!(lines(&warm.check()), lines(&load(&[("/main.rs", "crate:main", text)], 1).check()), "{what}, {way}");
        }
    }
}

/// A file that another reads as text.
#[test]
fn an_included_file_is_linted_again() {
    let main = "mod part; mod again { include!(\"part.rs\"); }";
    let part = |body: &str| format!("pub fn f() {{ {body} }}\n");
    let mut warm = load(&[("/main.rs", "crate:main", main), ("/part.rs", "", &part(""))], 1);
    warm.check();
    warm.change([(FileId::from_raw(1), part("Some(1u8).unwrap();"))]);
    assert_eq!(warm.check().len(), 1);
}

/// A module inside a function's body isn't among its crate's modules.
#[test]
fn a_file_that_a_body_has_as_a_module_is_linted_there_again() {
    let one = "#[path = \"part.rs\"] mod part; pub struct Out; impl Out { pub fn get(&self) -> Option<u8> { None } }";
    let two = "fn f() { #[path = \"part.rs\"] mod part; }";
    let part = |body: &str| format!("pub fn f() {{ {body} }}\n");
    let run = |part: &str| load(&[("/one.rs", "crate:one", one), ("/two.rs", "crate:two", two), ("/part.rs", "", part)], 1);
    let mut warm = run(&part(""));
    warm.check();
    let new = part("Some(1u8).unwrap();");
    warm.change([(FileId::from_raw(2), new.clone())]);
    assert_eq!(warm.check(), run(&new).check());
}

/// clippy 1.100.1 on the same lines, with its default settings: what only runs at compile time may unwrap.
#[test]
fn a_constant_may_unwrap() {
    let text = "
const C: u8 = Some(1u8).unwrap();
static S: u8 = Some(1u8).unwrap();
const _: () = { let _x = Some(1u8).unwrap(); };
struct T;
impl T { const A: u8 = Some(1u8).unwrap(); }
enum E { V = Some(1isize).unwrap() }
const F: fn() -> u8 = || { Some(1u8).unwrap() }; // reported
const fn cf(x: Option<u8>) -> u8 { x.unwrap() } // reported
fn inline() -> u8 { const { Some(1u8).unwrap() } }
fn array() -> [u8; Some(2usize).unwrap()] { [0; Some(2usize).unwrap()] }
fn elements() -> [u8; 1] { [Some(2u8).unwrap()] } // reported
fn generic<const N: usize>() {}
fn arg() { generic::<{ Some(2usize).unwrap() }>(); }
fn closure() { let _a = [0; { let _c = || Some(1u8).unwrap(); 1 }]; } // reported
const K: u8 = { fn inner() -> u8 { Some(1u8).unwrap() } 1 }; // reported
fn local() { const X: u8 = Some(1u8).unwrap(); }
const M: () = { Ok::<u8, u8>(1); }; // reported
async fn fut() -> u8 { Some(1u8).unwrap() } // reported
#[allow(clippy::restriction)] fn group() { Some(1u8).unwrap(); }
#[allow(unused)] fn other_group() { Ok::<u8, u8>(1); }
#[allow(unused_variables)] fn other_lint() { Ok::<u8, u8>(1); } // reported
";
    let found = load(&[("/main.rs", "crate:main", text)], 1).check();
    let found: Vec<u32> = found.iter().map(|(_, line, ..)| *line).collect();
    let marked: Vec<u32> = (1..).zip(text.lines()).filter(|(_, l)| l.ends_with("// reported")).map(|(n, _)| n).collect();
    assert_eq!(found, marked);
}
