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

use super::{Engine, Finding};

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

const SLOTS: [(&str, &[&str]); 25] = [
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
    ("n", &["0", "1", "2 - 2", "{ let x: Option<usize> = None; x.unwrap() }"]),
    ("hidden", &["It", "Other", "loop {}"]),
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
    let mut fixture = String::from("//- minicore: all\n");
    for ((path, meta, _), text) in FILES.iter().zip(texts) {
        fixture += &format!("//- {path} {meta}\n{text}\n");
    }
    let parsed = ChangeFixture::parse_with_proc_macros(&fixture, CORE, Vec::new());
    let mut db = RootDatabase::default();
    parsed.change.apply(&mut db);
    let names = FILES.iter().zip(&parsed.files).map(|((path, ..), id)| (id.file_id(), (*path).to_owned()));
    let mut engine = Engine::new(db, names, threads);
    // The fixture reader trims what it reads; an edit gives whole texts.
    engine.change(files(texts));
    engine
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
        let (incremental, full) = (warm.check(), scratch(&texts));
        if incremental != full {
            let missed: Vec<_> = lines(&full.difference(&incremental).cloned().collect());
            let stale: Vec<_> = lines(&incremental.difference(&full).cloned().collect());
            let (name, to) = (SLOTS[slot].0, SLOTS[slot].1[to % SLOTS[slot].1.len()]);
            return Err(format!("edit {n}, {name} = {to:?}: missed {missed:#?}, stale {stale:#?}"));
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
    .runs(100)
    .failure_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/target/tear-failures"))
    .slow_case_ms(None)
    .total_generation_timeout_ms(None)
    .check();
    println!("{} edits, {} of them changed the findings", edits_run.get(), edits_seen.get());
    assert!(edits_seen.get() >= 50, "only {} of {} edits changed the findings", edits_seen.get(), edits_run.get());
}
