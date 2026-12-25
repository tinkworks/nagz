//! The re-check misses nothing: over random edits it gives what a full pass on a new database gives.
//!
//! The workspace has two crates and a file both include. Each `@name@` in it is a slot with a few texts, and an edit
//! gives one slot another text: bodies, signatures, impls, associated types, imports, macros, attributes, constants,
//! code that doesn't parse. After every edit the engine that saw all edits so far must report what a new one does.

use std::cell::{Cell, RefCell};
use std::ops::{Deref, DerefMut};
use std::rc::{Rc, Weak};
use std::sync::{PoisonError, RwLock, RwLockReadGuard};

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
pub(super) const FILES: [(&str, &str, &str); 9] = [
    (
        "/base/lib.rs",
        "crate:base cfg:test",
        "@crate_allow@
#[macro_use] mod macros;
@mod_allow@
pub mod a;
pub mod b;
mod lost;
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
    // What a body can let others see: a hidden type, a constant's value, an impl. Each `seen_` function gets an answer from
    // the solver's cache that computing the length of its array left there, so unpatched rust-analyzer doesn't know that it
    // depends on the body that the slot is in; the patched solver cache does.
    (
        "/base/lost.rs",
        "",
        "struct NoSend;
impl !Send for NoSend {}
trait Leak { fn leak(&self) -> Option<u8> { None } }
impl<T: Send> Leak for T {}
fn opaque() -> impl Sized { @opaque@ }
fn seen_hidden() { let _a: [u8; HIDDEN] = [1u8]; opaque().leak().unwrap(); }
const HIDDEN: usize = { let _c = || { opaque().leak(); }; 1 };
trait Len { type Out; fn of(&self) -> Self::Out; }
impl Len for [u8; 1] { type Out = Option<u8>; fn of(&self) -> Option<u8> { None } }
impl Len for [u8; 2] { type Out = Result<u8, u8>; fn of(&self) -> Result<u8, u8> { Ok(1) } }
const fn length() -> usize { @length@ }
const LENGTH: usize = length();
fn sized() -> [u8; LENGTH] { [1; LENGTH] }
fn seen_value() { let _a: [u8; VALUE] = [1u8]; sized().of(); }
const VALUE: usize = { sized().of(); 1 };
fn scope() {
    struct In;
    @impl@
    fn seen_impl() { let _a: [u8; IMPL] = [1u8]; In.of(); }
    const IMPL: usize = { In.of(); 1 };
}
",
    ),
    (
        "/app/main.rs",
        "crate:app deps:base cfg:test",
        "use base::{run, a::{It, Other, make, fails, declared, hidden}, b::{Show, Loud}};
#[path = \"../shared/common.rs\"]
mod common;
#[path = \"../shared/inc.rs\"]
mod inc;
pub struct Local;
impl Local { pub fn only(&self) -> u8 { 1 } }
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
    // `solo` reads it with `include!` and `app` has it as a module. `app` doesn't use `solo`, so an edit in `app` keeps the
    // answer of `solo`, on a new database that hasn't expanded the `include!`.
    (
        "/shared/inc.rs",
        "",
        "pub fn included() { crate::Local.get(); crate::Local.get().unwrap(); @inc_body@ }
@inc_item@
",
    ),
    (
        "/solo/lib.rs",
        "crate:solo cfg:test",
        "pub struct Local;
impl Local { pub fn get(&self) -> Option<u8> { None } pub fn only(&self) -> Result<u8, u8> { Ok(1) } }
include!(\"../shared/inc.rs\");
",
    ),
];

pub(super) const SLOTS: [(&str, &[&str]); 32] = [
    ("opaque", &["1u8", "NoSend", "Some(1u8).unwrap(); 1u8"]),
    ("length", &["1", "2", "1 + 1"]),
    (
        "impl",
        &[
            "impl Len for In { type Out = Option<u8>; fn of(&self) -> Option<u8> { None } }",
            "impl Len for In { type Out = Result<u8, u8>; fn of(&self) -> Result<u8, u8> { Ok(1) } }",
            "",
        ],
    ),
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
    ("inc_body", &["", "crate::Local.get().unwrap().unwrap();", "Some(1u8).unwrap();"]),
    ("inc_item", &["", "pub fn extra() { crate::Local.only(); }", "pub fn extra() { crate::Local.only().unwrap(); }", "pub struct Extra;"]),
];

/// The slots that decide whether the answer of a crate that an edit doesn't reach is still true: an edit of `app`, then of
/// the file that `solo` includes. The generator picks them more often than the rest.
pub(super) const HOT: [&str; 6] = ["app_get", "app_get", "app_body", "inc_item", "inc_item", "inc_body"];

/// The slot that the generator's number stands for.
pub(super) fn slot_at(n: usize) -> usize {
    let named = |name: &str| SLOTS.iter().position(|(slot, _)| *slot == name).expect("a slot");
    if n < SLOTS.len() { n } else { named(HOT[(n - SLOTS.len()) % HOT.len()]) }
}

pub(super) type Choices = Vec<usize>;

/// The files' texts, in `FILES`' order.
pub(super) fn render(choices: &Choices) -> Vec<String> {
    let fill = |text: &str| {
        SLOTS
            .iter()
            .zip(choices)
            .fold(text.to_owned(), |text, ((name, texts), &c)| text.replace(&format!("@{name}@"), texts[c % texts.len()]))
    };
    FILES.iter().map(|(_, _, text)| fill(text)).collect()
}

/// Held for reading by every engine a test makes ([`load`]) while it lives, and for writing by a test that must prune
/// ([`alone`]): a prune is done only when the process holds one database, so such a test runs with no other test's.
static DATABASES: RwLock<()> = RwLock::new(());

thread_local! {
    /// Whether this thread is in [`alone`]: what it loads then takes no read lock of its own.
    static ALONE: Cell<bool> = const { Cell::new(false) };
    /// This thread's read lock on [`DATABASES`] while an engine of it holds it: a second engine shares it. Locking again
    /// while a test waits to write would wait for that test, which waits for this one.
    static SHARED: RefCell<Weak<RwLockReadGuard<'static, ()>>> = const { RefCell::new(Weak::new()) };
}

fn read_lock() -> Rc<RwLockReadGuard<'static, ()>> {
    SHARED.with_borrow_mut(|held| {
        held.upgrade().unwrap_or_else(|| {
            let new = Rc::new(DATABASES.read().unwrap_or_else(PoisonError::into_inner));
            *held = Rc::downgrade(&new);
            new
        })
    })
}

/// Runs `f` while no other test holds a database. Its engines are the only databases of the process, so their prunes are done.
fn alone<R>(f: impl FnOnce() -> R) -> R {
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            ALONE.set(false);
        }
    }
    let _all = DATABASES.write().unwrap_or_else(PoisonError::into_inner);
    ALONE.set(true);
    let _leave = Leave;
    f()
}

/// An engine and its hold on [`DATABASES`], dropped after it.
pub(super) struct Loaded {
    engine: Engine,
    _shared: Option<Rc<RwLockReadGuard<'static, ()>>>,
}

impl Deref for Loaded {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        &self.engine
    }
}

impl DerefMut for Loaded {
    fn deref_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }
}

pub(super) fn engine(texts: &[String], threads: usize) -> Loaded {
    let files: Vec<_> = FILES.iter().zip(texts).map(|((path, meta, _), text)| (*path, *meta, text.as_str())).collect();
    load(&files, threads)
}

pub(super) fn load(workspace: &[(&str, &str, &str)], threads: usize) -> Loaded {
    // Before the database is made.
    let shared = (!ALONE.get()).then(read_lock);
    let mut fixture = String::from("//- minicore: all\n");
    for (path, meta, text) in workspace {
        fixture += &format!("//- {path} {meta}\n{text}\n");
    }
    let parsed = ChangeFixture::parse_with_proc_macros(&fixture, CORE, Vec::new());
    let mut db = RootDatabase::default();
    parsed.change.apply(&mut db);
    // The fixture reader trims what it reads.
    let mut whole = ra_ap_hir::ChangeWithProcMacros::default();
    for (file, (.., text)) in (0..).map(FileId::from_raw).zip(workspace) {
        whole.change_file(file, Some((*text).to_owned()));
    }
    db.apply_change(whole);
    let names = workspace.iter().zip(&parsed.files).map(|((path, ..), id)| (id.file_id(), (*path).to_owned()));
    Loaded { engine: Engine::new(db, names, threads), _shared: shared }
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
    let (bodies, _) = engine.each(&engine.crates(), |db, krate, out| {
        let root = krate.data(db).root_file_id;
        out.extend(crate_bodies(db, krate).iter().map(|&def| (root, def)));
    });
    let (mut all, _) = engine.each(&bodies, |db, (root, def), out| {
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

pub(super) fn lines(found: &std::collections::BTreeSet<Finding>) -> Vec<String> {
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
        all.into_iter().filter(|f| f.starts_with("/shared/common.rs")).collect::<Vec<_>>()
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
    Ok(edits_are_full(start, edits, threads, None)?.0)
}

/// [`incremental_is_full`] with the warm engine pruning before each check that finds it over `slack` bytes (0: nearly each).
/// Returns how many edits changed the findings and how many times it pruned.
fn edits_are_full(start: &Choices, edits: &[(usize, usize)], threads: usize, slack: Option<usize>) -> Result<(usize, usize), String> {
    let mut choices = start.clone();
    let mut texts = render(&choices);
    let mut warm = engine(&texts, threads);
    warm.prune_over(slack);
    let mut before = warm.check();
    let mut changed = 0;
    for (n, &(slot, to)) in edits.iter().enumerate() {
        choices[slot] = to;
        let new = render(&choices);
        let edited = files(&new).into_iter().zip(&texts).filter(|((_, new), old)| new != *old).map(|(f, _)| f);
        warm.change(edited.collect::<Vec<_>>());
        texts = new;
        // The warm engine first: a prune must not meet a query running on another database.
        let incremental = warm.check();
        let mut fresh = engine(&texts, 1);
        let full = fresh.check();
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
    Ok((changed, warm.pruned()))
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

/// The sequence that the random test needs luck for: an edit in `app` keeps the answer of `base`, which includes the file
/// that the next edit changes.
#[test]
fn an_edit_of_a_file_that_a_kept_crate_includes_reaches_it() {
    let slot = |slot: &str| SLOTS.iter().position(|(name, _)| *name == slot).expect("a slot");
    let start = vec![0; SLOTS.len()];
    for (item, to) in [(1, 0), (2, 0), (1, 3), (3, 1)] {
        let edits = [(slot("app_get"), 1), (slot("inc_item"), item), (slot("app_get"), 2), (slot("inc_item"), to)];
        assert_eq!(incremental_is_full(&start, &edits, 1).map(|n| n >= 2), Ok(true), "{item} {to}");
    }
}

#[test]
fn a_recheck_gives_what_a_full_pass_gives() {
    let (edits_run, edits_seen) = (Cell::new(0), Cell::new(0));
    let start = gens::vec(gens::usize_range(0..=5), SLOTS.len()..=SLOTS.len());
    let edits = gens::vec(gens::tuple((gens::usize_range(0..=SLOTS.len() + 4 * HOT.len() - 1), gens::usize_range(0..=5))), 1..=8);
    let threads = gens::usize_range(1..=3);
    property((start, edits, threads), |_cx, (start, edits, threads): (Choices, Vec<(usize, usize)>, usize)| {
        let edits: Vec<_> = edits.iter().map(|&(n, to)| (slot_at(n), to)).collect();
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

/// Pruning changes no finding: the same generated edits, with the engine pruning before every check but the first, give
/// what a new database gives, in findings and in the type of every expression and every method resolution. The new
/// database of an edit is dropped before the next check, and no other test holds one, so every prune is done.
#[test]
fn a_recheck_after_pruning_gives_what_a_full_pass_gives() {
    alone(a_recheck_after_pruning);
}

fn a_recheck_after_pruning() {
    let pruned = Cell::new(0);
    let start = gens::vec(gens::usize_range(0..=5), SLOTS.len()..=SLOTS.len());
    let edits = gens::vec(gens::tuple((gens::usize_range(0..=SLOTS.len() + 4 * HOT.len() - 1), gens::usize_range(0..=5))), 1..=8);
    let threads = gens::usize_range(1..=3);
    property((start, edits, threads), |_cx, (start, edits, threads): (Choices, Vec<(usize, usize)>, usize)| {
        let edits: Vec<_> = edits.iter().map(|&(n, to)| (slot_at(n), to)).collect();
        match edits_are_full(&start, &edits, threads, Some(0)) {
            Ok((_, n)) => {
                prop_assert_eq!(n, edits.len(), "a prune before each check after the first");
                pruned.set(pruned.get() + n);
            }
            Err(e) => prop_assert!(false, "{e}"),
        }
    })
    .runs(std::env::var("NAGZ_HIR_RUNS").map_or(100, |n| n.parse().expect("a number of runs")))
    .failure_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/target/tear-failures"))
    .slow_case_ms(None)
    .total_generation_timeout_ms(None)
    .check();
    println!("{} prunes", pruned.get());
    assert!(pruned.get() >= 50, "it pruned only {} times", pruned.get());
}

/// The same edits that each put types in no edit before used, on an engine that never prunes and one that prunes before
/// every check but the first: the findings and the types of every body are equal at every step. The two run one after the
/// other, so that the one that prunes is the only database of the process, and it prunes before each of its 30 checks.
#[test]
fn a_pruned_engine_and_one_that_never_prunes_agree_over_edits_that_differ_in_their_types() {
    const START: &str = "fn a(x: Option<u8>) -> u8 { x.unwrap() }\nfn b() { let _ = Some(1u8); }\n";
    let text = |n: usize| {
        let wide: String = (0..40)
            .map(|k| format!("let _: (Option<[u8; {m}]>, Box<dyn Fn([u8; {m}]) -> [u16; {m}]>) = loop {{}}; ", m = n * 40 + k))
            .collect();
        format!("{START}fn c(x: Option<u8>) {{ {wide} x.unwrap(); }}\n")
    };
    // The findings and the types after each edit, and how many prunes were done and skipped.
    let steps = |slack: Option<usize>| {
        let mut engine = load(&[("/main.rs", "crate:main", &text(0))], 1);
        engine.prune_over(slack);
        engine.check();
        let seen: Vec<_> = (1..=30)
            .map(|n| {
                engine.change([(FileId::from_raw(0), text(n))]);
                (lines(&engine.check()), types(&engine))
            })
            .collect();
        (seen, engine.pruned(), engine.skipped())
    };
    let (kept, ..) = steps(None);
    let (pruned, prunes, skipped) = alone(|| steps(Some(0)));
    for (n, (pruned, kept)) in pruned.iter().zip(&kept).enumerate() {
        assert_eq!(pruned, kept, "edit {}", n + 1);
    }
    assert_eq!((prunes, skipped), (30, 0));
}

/// A prune is not done while the process holds another database: `collect_garbage` would free what that one's queries
/// hold. It is done again once the other is dropped.
#[test]
fn a_prune_waits_until_the_engine_is_the_only_database() {
    alone(|| {
        let text = |ty: &str| format!("fn a(x: Option<{ty}>) {{ x.unwrap(); }}\n");
        let mut engine = load(&[("/main.rs", "crate:main", &text("u8"))], 1);
        engine.prune_over(Some(0));
        engine.check();
        let mut other = load(&[("/other.rs", "crate:other", &text("u16"))], 1);
        engine.change([(FileId::from_raw(0), text("u32"))]);
        let found = lines(&engine.check());
        assert_eq!((engine.pruned(), engine.skipped()), (0, 1));
        assert!(lines(&other.check()).iter().any(|f| f.contains("clippy::unwrap_used")), "the other database works");
        drop(other);
        engine.change([(FileId::from_raw(0), text("u64"))]);
        assert_eq!(lines(&engine.check()), found);
        assert_eq!((engine.pruned(), engine.skipped()), (1, 1));
    });
}

/// A thread that solved outside any query and outlives a prune drops its solver cache, unread, when it solves again: a
/// solver call outside a query is the execution `(0, 0)` and a prune starts no revision, so only the collection's number
/// tells that cache from a new one, and it may hold types the prune freed. Without a prune between, it keeps its cache.
#[test]
fn a_thread_that_outlives_a_prune_drops_its_solver_cache_unread() {
    alone(|| {
        let text = "struct S;\nfn a() -> Option<S> { None }\nfn b() -> u8 { 1 }\n";
        let mut engine = load(&[("/main.rs", "crate:main", text)], 1);
        engine.prune_over(Some(0));
        engine.check();
        let functions: Vec<hir_def::FunctionId> = engine
            .crates()
            .into_iter()
            .flat_map(|krate| crate_bodies(&engine.db, krate))
            .filter_map(|def| match def {
                &DefWithBodyId::FunctionId(f) => Some(f),
                _ => None,
            })
            .collect();
        let (to_solver, handles) = std::sync::mpsc::channel::<RootDatabase>();
        let (to_test, answers) = std::sync::mpsc::channel::<(Vec<bool>, u64)>();
        // Lives across the prune, as a thread a caller keeps would. It drops each handle before it answers, so that the
        // prune, which waits for every other handle, can run.
        let solver = std::thread::Builder::new().stack_size(super::STACK).spawn(move || {
            for db in handles {
                // `Type::is_copy` solves outside any query.
                let copy = |&f: &hir_def::FunctionId| ra_ap_hir::Function::from(f).ret_type(&db).is_copy(&db);
                let copy = hir_ty::attach_db(&db, || functions.iter().map(copy).collect());
                drop(db);
                to_test.send((copy, hir_ty::next_solver::stale_solver_caches_dropped())).expect("the test waits");
            }
        });
        let solver = solver.expect("a thread");
        let solve = |engine: &Loaded| {
            to_solver.send(engine.db.clone()).expect("the solver waits");
            answers.recv().expect("an answer")
        };
        let (first, dropped) = solve(&engine);
        assert_eq!((first.clone(), dropped), (vec![false, true], 0));
        // No change: the same revision. The solver's handle is gone, so this is the process's one database and it prunes.
        engine.check();
        assert_eq!((engine.pruned(), engine.skipped()), (1, 0));
        let (again, after_prune) = solve(&engine);
        assert_eq!(again, first);
        assert!(after_prune > 0, "the cache made before the prune was picked again");
        let (_, no_prune) = solve(&engine);
        assert_eq!(no_prune, after_prune, "a cache made after the prune is kept");
        drop(to_solver);
        solver.join().expect("the solver thread");
    });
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

/// The ways a crate can have a file that its module tree doesn't name, in `/two.rs`.
const ELSEWHERE: [&str; 10] = [
    "include!(\"part.rs\");",
    "include!(concat!(\"pa\", \"rt.rs\"));",
    "macro_rules! load { ($f:literal) => { include!(concat!($f, \".rs\")); } } load!(\"part\");",
    "macro_rules! load { ($f:ident) => { include!(concat!(stringify!($f), \".rs\")); } } load!(part);",
    "macro_rules! load { ($f:literal) => { include!($f); } }
// This comment stands between the macro and its call, so that no search of the text near the file's name finds the
// word that says what the name is for. A person can write as much here as they like, and so can a formatter, and rustc
// doesn't care.
load!(\"part.rs\");",
    "fn g() { #[path = \"part.rs\"] mod part; part::f(); }",
    "fn g() { #[ path = \"part.rs\"] mod part; part::f(); }",
    "fn g() { #[cfg_attr(all(), path = \"part.rs\")] mod part; part::f(); }",
    "fn g() { fn h() { #[path = \"part.rs\"] mod part; } }",
    "fn g() { include!(\"part.rs\"); }",
];

/// `/part.rs` is a module of `/one.rs`, and `/two.rs` has it in one of the ways above.
fn shared(one: &str, two: &str, part: &str) -> Loaded {
    load(&[("/one.rs", "crate:one", one), ("/two.rs", "crate:two", two), ("/part.rs", "", part)], 1)
}

/// The file's call means another thing in each crate, so an edit to it must be checked in both. `super::` in a module of
/// a body is that body's items, so the crate's own name is used.
#[test]
fn a_file_another_crate_reads_is_linted_there_again() {
    let one = "mod part; pub struct Local; impl Local { pub fn get(&self) -> u8 { 1 } }";
    let part = |body: &str| format!("pub fn f() {{ {body} }}\n");
    let mut wrong = Vec::new();
    for elsewhere in ELSEWHERE {
        let two = format!("{elsewhere}\npub struct Local; impl Local {{ pub fn get(&self) -> Result<u8, u8> {{ Ok(1) }} }}");
        let (old, new) = (part(""), part("crate::Local.get();"));
        let mut warm = shared(one, &two, &old);
        assert_eq!(warm.check().len(), 0, "{elsewhere}");
        for (text, findings) in [(&new, 1), (&old, 0), (&new, 1)] {
            warm.change([(FileId::from_raw(2), text.clone())]);
            let (found, full) = (lines(&warm.check()), lines(&shared(one, &two, text).check()));
            assert_eq!(full.len(), findings, "{elsewhere}: {full:?}");
            if found != full {
                wrong.push(format!("{elsewhere}: found {found:?}, a new engine {full:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// An edit in one crate keeps the answer of the other, on a new database that hasn't expanded anything of it. Then the
/// file that the other reads changes, with an edit that makes yet another database. The finding it gives or takes away is
/// in the crate whose answer was kept, so each way of reading a file is remembered across the first edit.
#[test]
fn a_kept_answer_still_knows_the_file_it_read() {
    let local = |of: &str| format!("pub struct Local; impl Local {{ pub fn get(&self) -> {of} {{ loop {{}} }} }}");
    let part = |call: &str, items: &str| format!("pub fn f() {{ {call} }}\n{items}");
    let (without, with) = (part("", ""), part("crate::Local.get();", "pub fn z() {}"));
    let mut wrong = Vec::new();
    // In one package, and in two that have a path between them.
    for packages in [1, 2] {
        for elsewhere in ELSEWHERE {
            // The edit that comes first is in `one`, which has the file as a module, or in `two`, which reads it otherwise.
            for first in [0, 1] {
                for appears in [true, false] {
                    let (start, end) = if appears { (&without, &with) } else { (&with, &without) };
                    let (module, roots, meta, part_at) = match packages {
                        1 => ("mod part;", ["/one.rs", "/two.rs"], ["crate:one", "crate:two"], "/part.rs"),
                        _ => (
                            "#[path = \"../two/part.rs\"] mod part;",
                            ["/one/lib.rs", "/two/lib.rs"],
                            ["crate:one new_source_root:local", "crate:two new_source_root:local"],
                            "/two/part.rs",
                        ),
                    };
                    let texts = [format!("{module} {}", local("u8")), format!("{elsewhere}\n{}", local("Result<u8, u8>"))];
                    let more = |texts: &[String; 2]| {
                        let mut texts = texts.clone();
                        texts[first].push_str("\nfn more() {}\n");
                        texts
                    };
                    let run = |texts: &[String; 2], part: &str| {
                        load(&[(roots[0], meta[0], &texts[0]), (roots[1], meta[1], &texts[1]), (part_at, "", part)], 1)
                    };
                    let what = format!(
                        "{packages} package(s), {elsewhere}, first edit in crate {first}, finding {}",
                        ["goes", "appears"][usize::from(appears)]
                    );
                    let mut warm = run(&texts, start);
                    warm.check();
                    let edited = more(&texts);
                    warm.change([(FileId::from_raw(first as u32), edited[first].clone())]);
                    let _ = warm.check();
                    warm.change([(FileId::from_raw(2), end.clone())]);
                    let (found, full) = (lines(&warm.check()), lines(&run(&edited, end).check()));
                    if found != full || full.len() != usize::from(appears) {
                        wrong.push(format!("{what}: found {found:?}, a new engine {full:?}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Why asking every crate again isn't enough: the edit leaves the hidden type in one crate and changes it in the other,
/// where `outer` got "it is `Send`" from the solver's cache while `K` was being computed (`LEAK`).
#[test]
fn a_file_another_crate_reads_can_hide_another_type_there() {
    let one = format!("mod part; use part::opaque; type Made = u8;{LEAK}");
    let part = |of: &str| format!("pub fn opaque() -> impl Sized {{ crate::{of}() }}\n");
    for elsewhere in &ELSEWHERE[..5] {
        let two = format!("{elsewhere}\ntype Made = NoSend;{LEAK}");
        let mut warm = shared(&one, &two, &part("a"));
        let before = warm.check();
        warm.change([(FileId::from_raw(2), part("b"))]);
        let full = shared(&one, &two, &part("b")).check();
        assert_ne!(before, full, "{elsewhere}");
        assert_eq!(lines(&warm.check()), lines(&full), "{elsewhere}");
    }
}

/// `outer` has a finding only while what `opaque` returns is `Send`.
const LEAK: &str = "
pub struct NoSend;
impl !Send for NoSend {}
pub fn a() -> u8 { 1 }
pub fn b() -> Made { loop {} }
trait Leak { fn leak(&self) -> Option<u8> { None } }
impl<T: Send> Leak for T {}
fn outer() { let _a: [u8; K] = [1u8]; opaque().leak().unwrap(); }
const K: usize = { let _c = || { opaque().leak(); }; 1 };
";

/// rust-analyzer finds a path only inside one source root, and gives each package its own.
#[test]
fn a_file_of_another_package_is_linted_in_both() {
    let local = |of: &str| format!("pub struct Local; impl Local {{ pub fn get(&self) -> {of} {{ loop {{}} }} }}");
    let one = format!("mod part; {}", local("u8"));
    for elsewhere in
        ["#[path = \"../one/part.rs\"] mod part;", "include!(\"../one/part.rs\");", "fn g() { #[path = \"../one/part.rs\"] mod part; }"]
    {
        let two = format!("{elsewhere} {}", local("Result<u8, u8>"));
        let run = |part: &str| {
            let root = |name| format!("crate:{name} new_source_root:local");
            let files = [("/one/lib.rs", &*root("one"), &*one), ("/one/part.rs", "", part), ("/two/lib.rs", &*root("two"), &*two)];
            load(&files, 1)
        };
        let new = "pub fn f() { crate::Local.get(); }\n";
        let mut warm = run("pub fn f() { }\n");
        assert_eq!(warm.check().len(), 0);
        warm.change([(FileId::from_raw(1), new.to_owned())]);
        let expected = ["/one/part.rs:1:14 unused_must_use unused `Result` that must be used"];
        assert_eq!(lines(&warm.check()), expected, "{elsewhere}");
        assert_eq!(lines(&run(new).check()), expected, "{elsewhere}");
    }
}

/// Two crates have `part.rs`, one by `#[path] mod` and one by `include!`; `side.rs` is a module of the first only and
/// gives what `Local::get` returns there. Edits in a row, each checked against a new engine: one to `side.rs` (the shared
/// file's call gets a finding or loses it, in the first crate only), one to the shared file outside a body (an attribute
/// on `f`, which then loses it or has it back), and the same in the other order. In one package, and in two, where
/// rust-analyzer would not follow the path out of a package's source root.
#[test]
fn an_edit_of_another_file_and_one_outside_a_body_of_a_shared_file_give_what_a_new_process_gives() {
    let part = |allow: &str| format!("{allow} pub fn f() {{ crate::Local.get(); }}\n");
    let side = |out: &str| format!("pub type Out = {out};\n");
    let local = |out: &str| format!("pub struct Local; impl Local {{ pub fn get(&self) -> {out} {{ loop {{}} }} }}");
    let allow = "#[allow(unused_must_use)]";
    let layouts: [(&str, [&str; 2]); 4] = [
        ("one package, #[path] and include!", ["#[path = \"part.rs\"] mod part; mod side;", "include!(\"part.rs\");"]),
        ("one package, include! and #[path]", ["include!(\"part.rs\"); mod side;", "#[path = \"part.rs\"] mod part;"]),
        ("two packages, #[path] and include!", ["#[path = \"part.rs\"] mod part; mod side;", "include!(\"../one/part.rs\");"]),
        ("two packages, include! and #[path]", ["include!(\"part.rs\"); mod side;", "#[path = \"../one/part.rs\"] mod part;"]),
    ];
    for (layout, [first, second]) in layouts {
        let two_packages = layout.starts_with("two");
        let (dir, other) = if two_packages { ("/one", "/two") } else { ("", "") };
        let run = |side_text: &str, part_text: &str, threads| {
            let (root_one, root_two) = if two_packages { (" new_source_root:local", " new_source_root:local") } else { ("", "") };
            let one = format!("{first} {}", local("side::Out"));
            let two = format!("{second} {}", local("u8"));
            let files = [
                (format!("{dir}/{}", if two_packages { "lib.rs" } else { "one.rs" }), format!("crate:one{root_one}"), one),
                (format!("{dir}/part.rs"), String::new(), part_text.to_owned()),
                (format!("{dir}/side.rs"), String::new(), side_text.to_owned()),
                (format!("{other}/{}", if two_packages { "lib.rs" } else { "two.rs" }), format!("crate:two{root_two}"), two),
            ];
            let files: Vec<_> = files.iter().map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str())).collect();
            load(&files, threads)
        };
        let (mut side_text, mut part_text) = (side("u8"), part(""));
        let mut warm = run(&side_text, &part_text, 1);
        assert!(warm.check().is_empty(), "{layout}");
        // The file that changes, its new text and how many findings follow: the first crate's `get` is `Out` there.
        let steps: [(u32, String, usize); 7] = [
            (2, side("Result<u8, u8>"), 1),
            (1, part(allow), 0),
            (2, side("u8"), 0),
            (1, part(""), 0),
            (2, side("Result<u8, u8>"), 1),
            (1, part(allow), 0),
            (1, part(""), 1),
        ];
        for (n, (file, text, findings)) in steps.into_iter().enumerate() {
            if file == 2 {
                side_text = text.clone()
            } else {
                part_text = text.clone()
            }
            warm.change([(FileId::from_raw(file), text)]);
            let (found, full) = (lines(&warm.check()), lines(&run(&side_text, &part_text, 1).check()));
            assert_eq!(full.len(), findings, "{layout}, edit {n}: {full:?}");
            assert_eq!(found, full, "{layout}, edit {n}");
        }
    }
}

/// Functions that need each other's hidden types, which rustc rejects, make rust-analyzer panic. The rest is linted, the
/// engine names what wasn't, and the edit that repairs it is checked as any other.
#[test]
fn a_panic_costs_the_bodies_it_is_in_and_is_named() {
    let text = |g: &str, comment: &str| {
        format!(
            "trait Loud {{ fn loud(&self) {{}} }} impl<T: Send> Loud for T {{}}
fn h() {{ f().loud(); }}
fn f() -> impl Sized {{ g().loud(); g() }}
fn g() -> impl Sized {{ {g} 1u8 }}
fn other() {{ Some(1u8).unwrap(); }} {comment}
"
        )
    };
    let run = |text: &str, threads| load(&[("/main.rs", "crate:main", text)], threads);
    for threads in [1, 3] {
        let mut warm = run(&text("", ""), threads);
        let before = warm.check();
        assert_eq!((before.len(), warm.failures().len()), (1, 0));
        for new in ["// new", "// newer"] {
            warm.change([(FileId::from_raw(0), text("f().loud();", new))]);
            assert_eq!(warm.check(), before, "the finding in `other`");
            let failures: Vec<_> = warm.failures().into_iter().collect();
            assert_eq!(failures.len(), 3, "{failures:?}");
            for (line, what) in (2..).zip(&failures) {
                assert!(what.starts_with(&format!("the body at /main.rs:{line}: ")), "{failures:?}");
            }
            warm.change([(FileId::from_raw(0), text("", new))]);
            assert_eq!((warm.check(), warm.failures().len()), (before.clone(), 0));
        }
        warm.change([(FileId::from_raw(0), text("f().loud();", "// newer"))]);
        assert_eq!(warm.check(), before, "after the same edit again");
    }
}

/// clippy 1.100.1 on the same lines: a reason names no lint, and the last of an item's attributes counts.
#[test]
fn the_last_attribute_that_names_a_lint_counts() {
    let text = "
#[allow(dead_code, reason = \"unused\")] fn a() { Ok::<u8, u8>(1); } // reported
#[allow(dead_code, reason = \"unused, for now\")] fn b() { Ok::<u8, u8>(1); } // reported
#[allow(dead_code, reason = \"unused (see #12)\")] fn c() { Ok::<u8, u8>(1); } // reported
#[allow(unused_must_use, reason = \"a, b\")] fn d() { Ok::<u8, u8>(1); }
#[allow(unused_must_use)] #[warn(unused_must_use)] fn e() { Ok::<u8, u8>(1); } // reported
#[warn(unused_must_use)] #[allow(unused_must_use)] fn f() { Ok::<u8, u8>(1); }
#[allow(unused)] #[warn(unused_must_use)] fn g() { Ok::<u8, u8>(1); } // reported
#[warn(unused_must_use)] #[allow(unused)] fn h() { Ok::<u8, u8>(1); }
#[warn(unused_must_use)] fn i() { #![allow(unused_must_use)] Ok::<u8, u8>(1); }
#[allow(unused_must_use)] fn j() { #![warn(unused_must_use)] Ok::<u8, u8>(1); } // reported
#[allow(unused_must_use)] mod k { #![warn(unused_must_use)] fn k() { Ok::<u8, u8>(1); } } // reported
#[allow( /* why */ clippy :: unwrap_used , )] fn l() { Some(1u8).unwrap(); }
#[cfg_attr(test, allow(dead_code), allow(unused_must_use))] #[cfg(test)] fn m() { Ok::<u8, u8>(1); }
#[allow(dead_code, reason = \"cfg(test)\")] #[cfg_attr(test, allow(unused_must_use))] fn n() { Ok::<u8, u8>(1); } // reported
";
    let found = load(&[("/main.rs", "crate:main cfg:test", text)], 1).check();
    let found: Vec<u32> = found.iter().map(|(_, line, ..)| *line).collect();
    let marked: Vec<u32> = (1..).zip(text.lines()).filter(|(_, l)| l.ends_with("// reported")).map(|(n, _)| n).collect();
    assert_eq!(found, marked);
}

/// A file that another reads as text can change more than its own items.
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

/// An edit in a crate leaves the findings of those that don't use it alone.
#[test]
fn a_crate_that_does_not_use_the_edited_one_is_not_linted_again() {
    let mut choices = vec![0; SLOTS.len()];
    let mut warm = engine(&render(&choices), 1);
    let all = warm.check();
    let slot = SLOTS.iter().position(|(name, _)| *name == "app_get").expect("a slot");
    choices[slot] = 1;
    let main = FILES.iter().position(|(path, ..)| *path == "/app/main.rs").expect("a file");
    warm.change([(FileId::from_raw(main as u32), render(&choices)[main].clone())]);
    let after = warm.check();
    assert_ne!(after, all);
    assert_eq!(after, scratch(&render(&choices)));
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
