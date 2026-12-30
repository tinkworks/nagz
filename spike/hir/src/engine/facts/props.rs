//! An index that saw random edits says what a new one says, and what an engine without one finds. The workspace and its edits
//! are those of `engine/props.rs`, and small ones for what they don't have.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use tear_pbt::prelude::*;
use tear_pbt::property;

use super::super::props::{Choices, FILES, HOT, SLOTS, engine, lines, load, render, slot_at};
use super::change::{Red, red};
use super::{Index, Now, Texts, build, check, not_silent, store, unanswered, update};

fn texts_of(choices: &Choices) -> Texts {
    FILES.iter().map(|(path, ..)| (*path).to_owned()).zip(render(choices)).collect()
}

fn now(texts: &Texts, old: Option<&Index>) -> Now {
    let mut now = Now::new(BTreeMap::new(), texts.clone(), old, |_| None);
    // Each crate is a package, so that what a path begins with counts. `/shared/` is none's: others load what is there.
    let dirs = texts.keys().filter(|p| p.ends_with("/lib.rs") || p.ends_with("/main.rs"));
    now.packages = dirs.map(|p| super::outline::dir_of(p).to_owned() + "/").collect();
    now
}

/// Brings `old` up to `now` in every way there is and compares each with a new index. Returns the new index and how many
/// facts were kept.
fn agrees(old: &Index, now: &Now, engine: &mut super::Engine) -> Result<(Index, usize), String> {
    let (new, _) = build(engine, now);
    let findings = engine.check();
    let whole = check(&new, now, &Red::default());
    if whole != findings {
        let (missed, stale) = (findings.difference(&whole).cloned().collect(), whole.difference(&findings).cloned().collect());
        return Err(format!("a new index misses {:#?} and adds {:#?}", lines(&missed), lines(&stale)));
    }
    let wrong = not_silent(&new, now);
    if !wrong.is_empty() {
        return Err(format!("items that no lint can fire in: {wrong:#?}"));
    }
    let red = red(old, &now.files, &now.includes);
    let items: usize = now.files.values().map(|o| o.units.len()).sum();
    if red.all.is_some() {
        return Ok((new, 0));
    }
    let (updated, _) = update(engine, old, now, &red);
    for (path, facts) in &new.facts {
        for ((unit, new), had) in now.files[path].units.iter().zip(facts).zip(&updated.facts[path]) {
            if new != had {
                return Err(format!("{path} {}: kept {had:#?}\nand not {new:#?}", unit.key));
            }
        }
    }
    if store::write(&updated) != store::write(&new) {
        return Err("the bytes of two equal indexes differ".into());
    }
    let some = check(old, now, &red);
    let stale: BTreeSet<_> = some.difference(&findings).cloned().collect();
    if !stale.is_empty() {
        return Err(format!("a check with no engine adds {:#?}", lines(&stale)));
    }
    // Every finding that the check doesn't have is in an item that it says it has no answer for.
    let left = Index { facts: only(&new, &unanswered(old, now, &red)), ..new.clone() };
    let left = check(&left, now, &Red::default());
    let hidden: BTreeSet<_> = findings.difference(&some).filter(|f| !left.contains(*f)).cloned().collect();
    if !hidden.is_empty() {
        return Err(format!("a check with no engine doesn't say that it has no answer for {:#?}", lines(&hidden)));
    }
    Ok((new, items - red.count()))
}

/// The facts of an index for these units alone.
fn only(index: &Index, units: &Red) -> BTreeMap<String, Vec<super::Fact>> {
    let mut facts = index.facts.clone();
    for (file, facts) in &mut facts {
        (0..).zip(facts).filter(|(n, _)| !units.has(file, *n)).for_each(|(_, f)| f.sites.clear());
    }
    facts
}

#[derive(Default)]
struct Seen {
    edits: usize,
    kept: usize,
    everything: usize,
}

/// Each edit against the index of the one before it, and against the first index: a branch that is far behind.
fn edits_agree(start: &Choices, edits: &[(usize, usize)]) -> Result<Seen, String> {
    let mut choices = start.clone();
    let texts = texts_of(&choices);
    let (first, _) = build(&mut engine(&render(&choices), 1), &now(&texts, None));
    let read = store::read(&store::write(&first)).map_err(|e| format!("an index doesn't read back: {e}"))?;
    if read != first {
        return Err("an index reads back as another".into());
    }
    let mut last = read;
    let mut seen = Seen::default();
    for (n, &(slot, to)) in edits.iter().enumerate() {
        choices[slot] = to;
        let said = |e: String| format!("edit {n}, {} = {:?}: {e}", SLOTS[slot].0, SLOTS[slot].1[to % SLOTS[slot].1.len()]);
        let texts = texts_of(&choices);
        let mut engine = engine(&render(&choices), 1);
        let (new, kept) = agrees(&last, &now(&texts, Some(&last)), &mut engine).map_err(said)?;
        agrees(&first, &now(&texts, Some(&first)), &mut engine).map_err(|e| format!("from the first index, {}", said(e)))?;
        seen.edits += 1;
        seen.kept += kept;
        seen.everything += usize::from(kept == 0);
        last = new;
    }
    Ok(seen)
}

#[test]
fn an_updated_index_is_a_new_one() {
    let (edits_run, kept, everything) = (Cell::new(0), Cell::new(0), Cell::new(0));
    let start = gens::vec(gens::usize_range(0..=5), SLOTS.len()..=SLOTS.len());
    let edits = gens::vec(gens::tuple((gens::usize_range(0..=SLOTS.len() + 4 * HOT.len() - 1), gens::usize_range(0..=5))), 1..=6);
    property((start, edits), |_cx, (start, edits): (Choices, Vec<(usize, usize)>)| {
        let edits: Vec<_> = edits.iter().map(|&(n, to)| (slot_at(n), to)).collect();
        match edits_agree(&start, &edits) {
            Ok(seen) => {
                edits_run.set(edits_run.get() + seen.edits);
                kept.set(kept.get() + seen.kept);
                everything.set(everything.get() + seen.everything);
            }
            Err(e) => prop_assert!(false, "{e}"),
        }
    })
    .runs(std::env::var("NAGZ_HIR_RUNS").map_or(60, |n| n.parse().expect("a number of runs")))
    .failure_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/target/tear-failures"))
    .slow_case_ms(None)
    // It waits for the tests that must be alone.
    .total_generation_timeout_ms(None)
    .check();
    eprintln!("{} edits, {} facts kept in all, {} edits kept none", edits_run.get(), kept.get(), everything.get());
    assert!(everything.get() * 2 < edits_run.get(), "most edits must keep something, or this shows nothing");
}

/// Every slot, from its first text to each other: what the random test only meets with luck.
#[test]
fn every_single_edit_agrees() {
    let mut wrong = Vec::new();
    for (slot, (_, texts)) in SLOTS.iter().enumerate() {
        let edits: Vec<(usize, usize)> = (1..texts.len()).map(|to| (slot, to)).collect();
        wrong.extend(edits_agree(&vec![0; SLOTS.len()], &edits).err());
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// What the workspace of `engine/props.rs` has no edits for: files and modules that come and go, items that move, imports of
/// each scope, derives, sizes, and names that two items have. Each slot is a file's part, or a file that isn't always there.
const SHAPES: [(&str, &str, &str); 14] = [
    (
        "/low/lib.rs",
        "crate:low cfg:test",
        "pub mod kinds;
@low_mods@
pub mod deep;
pub mod given;
pub mod taken;
mod calls;
pub mod lends;
mod borrows;
@low_use@
@low_items@
pub fn pick() -> @pick@ { loop {} }
pub fn hidden() -> impl Sized { kinds::Small::new().@hidden@ }
pub struct Stuck;
impl !Send for Stuck {}
pub struct Given(@gives@);
pub struct Gives;
impl Gives { pub fn give(&self) -> Given { loop {} } }
pub enum Choice { One, @variant@ }
pub fn giver() -> Gives { Gives }
pub trait Leak { fn leak(&self) -> Option<u8> { None } }
impl<T: Send> Leak for T {}
pub trait Has { type Out; const SIZE: usize; }
impl Has for Gives { type Out = @out@; const SIZE: usize = @size@; }
pub type Projected = <Gives as Has>::Out;
pub fn projects() -> <Gives as Has>::Out { loop {} }
pub fn projects_by_alias() -> Projected { loop {} }
impl Gives { pub const fn long() -> usize { @long@ } }
pub enum ByMethod { A([u8; Gives::long()]), B }
pub enum ByConst { A([u8; <Gives as Has>::SIZE]), B }
pub fn sized() -> [Given; Gives::long()] { loop {} }
fn through_a_method() -> impl Sized { giver().give() }
pub fn seen() { through_a_method().leak().unwrap(); }
",
    ),
    (
        "/low/kinds.rs",
        "",
        "@small_derive@
pub struct Small { @small_fields@ }
impl Small { pub const fn new() -> Small { loop {} } @small_items@ }
@small_impls@
pub enum Sized3 { A(Small), B(Inner), C }
@inner_derive@
pub struct Inner { pub at: @inner@ }
pub type Alias = @alias@;
pub const LEN: usize = @len@;
pub struct Holds<T>(pub T, pub [u8; LEN]);
impl<T: Clone> Clone for Holds<T> { fn clone(&self) -> Self { loop {} } }
@holds_copy@
",
    ),
    ("/low/extra.rs", "", "@extra@"),
    // What a signature or a size takes from an `impl`: a type or a constant of it, or what its `const fn` returns.
    (
        "/low/given.rs",
        "",
        "pub trait Project { type Out; }
pub trait Zero { const ZERO: usize = @zero@; }
pub trait Ranked { const RANK: usize = Rank::First as usize; }
pub enum Rank { First = @rank@ }
pub struct Stand;
pub struct Behind;
pub struct Plain;
pub struct Ranks;
macro_rules! project { ($t:ty) => { impl Project for Stand { type Out = $t; } } }
@project@
impl Project for Behind { type Out = <Stand as Project>::Out; }
impl Zero for Plain {}
impl Ranked for Plain {}
impl Zero for Ranks { const ZERO: usize = Rank::First as usize; }
pub type Through = <Stand as Project>::Out;
pub struct Sizes;
impl Sizes { pub const fn length() -> usize { @length@ } pub const fn count(&self) -> usize { @count@ } }
impl Sizes { @moved@ }
pub const SIZES: Sizes = Sizes;
#[must_use] pub struct Must;
pub struct Granted;
macro_rules! grant { ($t:ty) => { impl core::ops::Deref for Granted { type Target = $t; fn deref(&self) -> &$t { loop {} } } } }
pub(crate) use grant;
pub fn granted() -> <Granted as core::ops::Deref>::Target { loop {} }
pub struct Gains;
impl Gains { pub fn had(&self) {} @gains@ @makes@ }
pub trait Falls { fn gain(&self) -> u8 { 0 } }
impl Falls for Gains {}
macro_rules! call { ($e:expr) => { $e.gain() } }
macro_rules! call_by { ($e:expr) => { $crate::given::call!($e) } }
pub(crate) use {call, call_by};
// An `impl` for a type of no crate of the workspace: only the trait leads to it.
pub trait Foreign { type Out; }
impl Foreign for u8 { type Out = @foreign@; }
pub trait Below: Foreign {}
impl Below for u8 {}
pub type ByParameter<T: Foreign> = T::Out;
pub fn parameter<T: Foreign>(t: T) -> T::Out { loop {} }
pub fn bound<T: Foreign<Out = U>, U>(t: T) -> U { loop {} }
pub fn below<T: Below>(t: T) -> T::Out { loop {} }
pub fn by_alias<T: Foreign>(t: T) -> ByParameter<T> { loop {} }
impl Plain { pub fn method<T: Foreign>(&self, t: T) -> T::Out { loop {} } }
pub type Named<T: Project> = T::Out;
pub fn named_alias() -> Named<Stand> { loop {} }
pub type Whole = Named<Stand>;
pub fn whole_alias() -> Whole { loop {} }
pub fn told<U>() -> U where Stand: Project<Out = U> { loop {} }
pub struct Default<T = Stand>(T);
impl<T: Project> Project for Default<T> { type Out = T::Out; }
pub fn by_default() -> Named<Default> { loop {} }
pub trait Second { type Out; }
impl Second for Stand { type Out = u16; }
pub trait Third { type Out; }
impl Third for <Stand as Second>::Out { type Out = @third@; }
pub fn third<T: Third>(t: T) -> T::Out { loop {} }
macro_rules! out { ($t:ty) => { <$t as Project>::Out } }
pub fn by_macro() -> out!(Stand) { loop {} }
pub trait Makes { fn mint() -> u8 { 0 } }
impl Makes for Gains {}
macro_rules! make { ($t:ty) => { <$t>::mint() } }
pub(crate) use make;
pub fn beside() -> <Stand as Project>::Out { loop {} }
",
    ),
    (
        "/low/taken.rs",
        "",
        "use crate::given::*;
grant!(@granted@);
pub fn direct() -> <Stand as Project>::Out { loop {} }
pub fn behind() -> <Behind as Project>::Out { loop {} }
pub fn through() -> Through { loop {} }
pub fn plain() -> [Must; Plain::ZERO] { loop {} }
pub fn ranked() -> [Must; <Plain as Ranked>::RANK] { loop {} }
pub fn ranks() -> [Must; <Ranks as Zero>::ZERO] { loop {} }
pub fn first() -> [Must; Rank::First as usize] { loop {} }
pub fn counted() -> [Must; SIZES.count()] { loop {} }
pub struct Long { pub a: [u8; SIZES.count()] }
pub struct Moved { pub a: [u8; SIZES.moved()] }
pub enum Far { A([u8; Sizes::length()]), B }
pub enum Farther { A(Long), B }
pub enum Farthest { A(Moved), B }
",
    ),
    // One call in each: a function that one of them reaches would hide that another doesn't.
    (
        "/low/calls.rs",
        "",
        "use crate::{given, taken};
fn a() { taken::direct(); }
fn b() { taken::behind(); }
fn c() { taken::through(); }
fn d() { taken::plain(); }
fn e() { taken::ranked(); }
fn f() { taken::ranks(); }
fn g() { taken::first(); }
fn h() { taken::counted(); }
fn i() { given::beside(); }
fn j() { given::granted(); }
use given::{Falls, Gains};
static K: u8 = { let _c = || { Gains.gain(); }; 1 };
fn l() { let x = given::call!(Gains); x.clone(); }
fn m() { let x = given::call_by!(Gains); x.clone(); }
struct N;
impl N { const N: u8 = { let _c = || { Gains.gain(); }; 1 }; }
fn o() { given::parameter(1u8); }
fn p() { given::bound(1u8); }
fn q() { given::below(1u8); }
fn r() { given::by_alias(1u8); }
fn s() { given::Plain.method(1u8); }
fn t() { given::by_macro(); }
use given::Makes;
fn v() { let x = given::make!(Gains); x.clone(); }
fn w() { given::named_alias(); }
fn x() { given::whole_alias(); }
fn y() { given::told(); }
fn z() { given::by_default(); }
fn aa() { given::third(1u16); }
",
    ),
    // What `needless_borrow` takes from elsewhere: the type that a borrow is for, and which method a receiver has without it.
    (
        "/low/lends.rs",
        "",
        "pub struct Owned;
impl Owned { @lend_own@ }
pub trait Lends { fn lend(&self) {} }
impl Lends for Owned {}
@lend_by_ref@
pub trait Marker {}
pub trait Also { @also@ }
@also_for@
pub trait Beside { @beside@ }
@beside_for@
pub fn takes(o: @takes@) {}
pub type Lent<'a> = @lent@;
pub fn by_alias(o: Lent<'_>) {}
pub struct Keeps<'a> { pub kept: @kept@ }
pub struct Other;
impl Other { pub fn lend(&self) {} }
pub trait Weighs { fn weigh(&self) -> crate::Stuck { loop {} } }
@weighs@
pub trait Falls { fn weigh(&self) -> u8 { 1 } }
impl Falls for &u8 {}
",
    ),
    (
        "/low/borrows.rs",
        "",
        "use crate::lends::{self, Lends, Owned};
fn a(o: &Owned) { lends::takes(&o); }
fn b(o: &Owned) { lends::by_alias(&o); }
fn c(o: &Owned) { let _k = lends::Keeps { kept: &o }; }
fn d(o: Owned) { (&o).lend(); }
mod also { use crate::lends::{Also, Lends, Owned}; fn e(o: Owned) { (&o).lend(); } }
mod beside { use crate::lends::{Beside, Lends, Owned}; fn f(o: Owned) { (&o).lend(); } }
mod imports { use crate::lends::{Lends, Owned}; @lend_use@ fn g(o: Owned) { (&o).lend(); } }
fn h(o: &Owned) { let _l: lends::Lent<'_> = &o; }
fn i(o: Owned) { (&&o).lend(); }
mod first { pub trait Through {} pub trait Veiled {} pub fn helper() -> Option<u8> { None } pub trait Carry { fn got(&self) -> u8 { 1 } } impl<T> Carry for T {} }
mod second { pub use self::Through as Veiled; pub fn helper() -> u8 { 1 } pub trait Through { fn lend(self, n: u8) where Self: Sized {} } impl Through for crate::lends::Owned {} pub trait Carry { fn got(&self) -> crate::Stuck { loop {} } } impl<T> Carry for T {} }
@lend_through@
mod renamed { use super::through::Through; use crate::lends::{Lends, Owned}; fn j(o: Owned) { (&o).lend(); } }
mod carries { use super::through::Carry; pub fn hides(o: &crate::lends::Owned) -> impl Sized { o.got() } }
mod told { use crate::Leak; fn l(o: &crate::lends::Owned) { super::carries::hides(o).leak().unwrap(); } }
mod weighed { use crate::lends::{Falls, Weighs}; pub fn hides() -> impl Sized { 1u8.weigh() } }
mod sent { use crate::Leak; fn m() { super::weighed::hides().leak().unwrap(); } }
mod foreign { @reach_use@ fn k(o: crate::lends::Owned) { o.reach().unwrap(); } }
mod globbed { use super::through::*; use crate::lends::{Lends, Owned}; fn n(o: Owned) { (&o).lend(); } }
mod helped { use super::through::*; fn p() { helper().unwrap(); } }
mod handed { @hand_on@ }
mod handled { use super::handed::*; fn q() { helper().unwrap(); } }
mod veiled { use super::through::Veiled; use crate::lends::{Lends, Owned}; fn r(o: Owned) { (&o).lend(); } }
mod names { @near@ pub use core::fmt::Debug as Shown; }
mod near { use crate::lends::{Lends, Owned}; @near_use@ fn s(o: Owned) { (&o).lend(); } }
mod shown { @shown_use@ fn t(o: crate::lends::Owned) { o.reach().unwrap(); } }
mod twice { use super::through as onward; use self::onward::*; fn u() { helper().unwrap(); } }
mod one { pub use super::first as onto; }
mod two { pub use super::second as onto; }
mod chain { @chain@ pub use onto::*; }
mod chained { use super::chain::*; fn v() { helper().unwrap(); } }
mod gated { @gated@ fn w() { helper().unwrap(); } }
mod gated_trait { @gated@ use crate::lends::{Lends, Owned}; fn x(o: Owned) { (&o).lend(); } }
mod sorts { @sorts@ }
mod sorted { use super::sorts::Sort::*; fn y() { let Two = 1u8; Two.clone(); } }
",
    ),
    (
        "/low/deep/mod.rs",
        "",
        "pub mod inner;
@deep_use@
pub trait Reach { @reach@ }
impl Reach for crate::kinds::Small {}
impl Reach for crate::kinds::Inner { @reach_inner@ }
pub fn free() -> Option<u8> { None }
",
    ),
    (
        "/low/deep/inner.rs",
        "",
        "use super::*;
@inner_use@
pub enum Wide { A([u8; 300]), B(@wide@) }
pub enum Two { A(crate::kinds::Alias), B }
pub fn body(s: &crate::kinds::Small, i: &crate::kinds::Inner) {
    s.clone(); i.clone(); i.at.clone(); s.reach(); i.reach(); free(); free().unwrap(); named(); crate::pick(); crate::pick().clone();
    let h = crate::kinds::Holds(1u8, [0; crate::kinds::LEN]); h.clone(); @inner_body@
}
fn named() -> @named@ { loop {} }
",
    ),
    (
        "/top/main.rs",
        "crate:top deps:low cfg:test",
        "@top_mods@
use low::kinds::{self, Alias, Inner, Small};
use low::deep::Reach;
@top_use@
fn main() { let s = Small::new(); let t = s.clone(); t.reach(); t.own(); low::pick(); help(); }
fn far() { low::projects(); low::projects_by_alias(); low::projects().clone(); low::sized().clone(); }
fn uses(a: &Alias, i: &Inner) { a.clone(); i.reach().clone(); i.at.clone(); }
@top_items@
mod nested { @nested_use@ pub fn go(s: &low::kinds::Small) { s.reach(); s.own(); help(); } }
",
    ),
    ("/top/more.rs", "", "@more@"),
    (
        "/top/tests.rs",
        "",
        "use super::*;
#[test] fn t() { let s = Small::new(); s.clone(); help(); s.reach(); }
",
    ),
    (
        "/side/lib.rs",
        "crate:side deps:low cfg:test",
        "#![allow(unused_must_use)]
pub fn side(s: &low::kinds::Small) { s.clone(); #[warn(unused_must_use)] { s.reach(); } low::pick().clone(); }
pub struct Small; pub fn help() -> Option<u8> { None }
mod picks { use low::Choice::*; pub fn two() { let Two = 1u8; Two.clone(); } }
",
    ),
];

const PARTS: [(&str, &[&str]); 67] = [
    (
        "low_mods",
        &[
            "",
            "pub mod extra;",
            "mod extra; pub use extra::*;",
            "#[cfg(nothing)] pub mod extra;",
            "#[allow(clippy::clone_on_copy)] pub mod extra;",
        ],
    ),
    ("low_use", &["", "pub use kinds::Small as Other;", "use core::fmt::Debug;", "pub use deep::*;", "pub use deep::free as pick2;"]),
    (
        "low_items",
        &[
            "",
            "pub struct Inner;",
            "pub fn free() -> u8 { 1 }",
            "pub trait Own { fn own(&self) -> Option<u8> { None } } impl Own for kinds::Small {}",
        ],
    ),
    ("pick", &["Option<u8>", "u8", "kinds::Small", "Result<u8, kinds::Inner>", "impl Clone + use<>", "kinds::Alias"]),
    ("hidden", &["at()", "clone()"]),
    ("small_derive", &["", "#[derive(Clone)]", "#[derive(Clone, Copy)]", "#[must_use] #[derive(Clone, Copy)]", "/// A doc.\n"]),
    ("small_fields", &["", "a: u8", "a: [u8; 400]", "pub inner: Option<u8>"]),
    (
        "small_items",
        &[
            "",
            "pub fn at(&self) -> u8 { 1 }",
            "pub fn own(&self) -> Result<u8, u8> { Ok(1) }",
            "#[must_use] pub fn reach(&self) -> u8 { 1 }",
        ],
    ),
    (
        "small_impls",
        &[
            "",
            "impl Clone for Small { fn clone(&self) -> Small { loop {} } }",
            "impl core::ops::Deref for Small { type Target = Inner; fn deref(&self) -> &Inner { loop {} } }",
        ],
    ),
    ("inner_derive", &["#[derive(Clone)]", "#[derive(Clone, Copy)]", ""]),
    ("inner", &["u8", "[u8; 500]", "Option<u8>", "[u8; LEN]"]),
    ("alias", &["Small", "Inner", "u64", "[u16; LEN]", "Option<Inner>"]),
    ("len", &["1", "300", "{ const fn two() -> usize { 2 } two() }"]),
    ("holds_copy", &["", "impl<T: Copy> Copy for Holds<T> {}"]),
    (
        "extra",
        &[
            "",
            "pub fn free() -> Result<u8, u8> { Ok(1) }",
            "pub struct Extra; impl crate::deep::Reach for Extra {}",
            "impl Clone for crate::kinds::Small { fn clone(&self) -> Self { loop {} } }",
        ],
    ),
    ("deep_use", &["", "use crate::kinds::Inner;", "pub use crate::kinds::*;", "use crate::kinds::Small as Alias;"]),
    (
        "reach",
        &[
            "fn reach(&self) -> Option<u8> { None }",
            "#[must_use] fn reach(&self) -> u8 { 1 }",
            "fn reach(&self) -> u8 { 1 } fn own(&self) -> Option<u8> { None }",
            "fn reach(&self) -> crate::kinds::Alias { loop {} }",
        ],
    ),
    ("reach_inner", &["", "fn reach(&self) -> Option<u8> { Some(1) }"]),
    ("inner_use", &["", "use crate::pick as free;", "fn free() -> u8 { 1 }", "use super::Reach as _;", "use core::fmt::Debug;"]),
    ("wide", &["u8", "[u8; 299]", "crate::kinds::Small", "crate::kinds::Inner"]),
    (
        "inner_body",
        &["", "let free = || 1u8; free();", "fn named() -> Option<u8> { None } named().unwrap();", "\n // moved\n 1u8.clone();"],
    ),
    ("named", &["Option<u8>", "u8", "crate::kinds::Inner"]),
    ("top_mods", &["", "mod more;", "#[cfg(test)] mod tests;", "mod more; mod tests;", "#[path = \"more.rs\"] mod other;"]),
    ("top_use", &["fn help() -> u8 { 1 }", "use low::deep::free as help;", "use low::pick as help;", "use low::deep::*; fn help() {}"]),
    (
        "top_items",
        &[
            "",
            "trait Own { fn own(&self) -> Option<u8> { None } } impl Own for Small {}",
            "enum Big { A(Alias), B }",
            "macro_rules! help { () => { Some(1u8).unwrap() } } fn m() { help!(); }",
        ],
    ),
    (
        "nested_use",
        &[
            "use super::*;",
            "use super::help; use low::deep::Reach;",
            "use super::help; use core::fmt::Debug;",
            "use super::{help, Reach}; use low::*;",
            "fn help() -> Option<u8> { None }",
        ],
    ),
    ("more", &["", "pub fn help() -> Option<u8> { None }", "impl super::Holder for u8 {}", "pub struct Small;"]),
    // A file that isn't there is empty here, and its declaration goes with it: `files_at`.
    // What `through_a_method` hides, which its own text doesn't say.
    // What a signature elsewhere says by a projection, and what an enum's size comes from.
    ("out", &["u8", "Result<u8, u8>", "Stuck", "kinds::Alias"]),
    ("size", &["1", "1000", "Gives::long()"]),
    ("long", &["10", "1000", "kinds::LEN", "<Gives as Has>::SIZE + 1"]),
    // Brought in by a glob, it is what a pattern of its name means.
    ("variant", &["", "Two", "Three"]),
    ("gives", &["u8", "Stuck", "Option<Stuck>"]),
    (
        "project",
        &[
            "impl Project for Stand { type Out = u8; }",
            "impl Project for Stand { type Out = Result<u8, u8>; }",
            "impl Project for Stand where u8: Clone { type Out = Result<u8, u8>; }",
            "project!(u8);",
            "project!(Result<u8, u8>);",
        ],
    ),
    // A method that an `impl` gains, where a trait's was found.
    ("gains", &["", "pub fn gain(&self) -> Result<u8, u8> { Ok(1) }"]),
    ("makes", &["", "pub fn mint() -> Result<u8, u8> { Ok(1) }"]),
    ("third", &["u8", "Result<u8, u8>"]),
    ("foreign", &["u8", "Result<u8, u8>"]),
    ("granted", &["u8", "Result<u8, u8>"]),
    ("zero", &["1", "0"]),
    ("rank", &["1", "0"]),
    ("length", &["10", "1000", "0"]),
    ("count", &["10", "1000", "0", "Sizes::length()"]),
    (
        "moved",
        &[
            "pub const fn moved(&self) -> usize { 10 } } impl Sizes where u8: Clone {",
            "} impl Sizes where u8: Clone { pub const fn moved(&self) -> usize { 1000 }",
        ],
    ),
    ("lend_own", &["", "pub fn lend(self, n: u8) {}"]),
    ("lend_by_ref", &["", "impl Lends for &Owned {}"]),
    ("also", &["", "fn lend(self, n: u8) where Self: Sized {}"]),
    // For every type that is marked, which `Owned` isn't: clippy asks for no more than such an `impl`.
    ("also_for", &["impl<T: Marker> Also for T {}", "", "impl Also for Owned {}"]),
    ("beside", &["fn lend(self, n: u8) where Self: Sized {}", "fn lends(self, n: u8) where Self: Sized {}"]),
    ("beside_for", &["", "impl Beside for Owned {}", "impl<T: Marker> Beside for T {}", "impl Beside for Other {}"]),
    ("takes", &["&Owned", "&&Owned", "&dyn Lends"]),
    ("lent", &["&'a Owned", "&'a &'a Owned"]),
    ("kept", &["&'a Owned", "&'a &'a Owned"]),
    // Nobody reads `u8`: only the trait leads to the call, which hides what it gives.
    ("weighs", &["", "impl Weighs for u8 {}"]),
    // A trait of no crate of the workspace, which has its method for every type.
    ("reach_use", &["", "pub use core::fmt::Debug;", "use core::fmt::Debug;"]),
    ("lend_through", &["use first as through;", "use second as through;", "pub use second as through;"]),
    ("lend_use", &["", "use crate::lends::Beside;", "pub use crate::lends::Beside;", "pub use crate::lends::Beside as _;"]),
    // Beside it no fact is known after a change of `lend_through`, so it isn't in the first texts.
    ("hand_on", &["pub fn helper() -> Option<u8> { None }", "pub use super::through::*;"]),
    // A glob that gives what the path of a public one begins with.
    ("chain", &["use super::one::*;", "use super::two::*;"]),
    // Two private globs of which one is there: only their `cfg`s change.
    (
        "gated",
        &[
            "#[cfg(not(nothing))] use super::first::*; #[cfg(nothing)] use super::second::*;",
            "#[cfg(nothing)] use super::first::*; #[cfg(not(nothing))] use super::second::*;",
        ],
    ),
    // The same of two enums that a glob looks in.
    (
        "sorts",
        &[
            "#[cfg(not(nothing))] pub enum Sort { One } #[cfg(nothing)] pub enum Sort { One, Two }",
            "#[cfg(nothing)] pub enum Sort { One } #[cfg(not(nothing))] pub enum Sort { One, Two }",
        ],
    ),
    // Traits by a name that isn't theirs.
    ("near", &["pub use crate::lends::Beside as Near;", "pub trait Near {}"]),
    ("near_use", &["", "use super::names::Near;", "pub use super::names::Near;", "use super::names::Near as Nearer;"]),
    ("shown_use", &["", "use super::names::Shown;", "pub use super::names::Shown;"]),
    ("no_extra", &["", "gone"]),
    ("no_more", &["", "gone"]),
    ("no_tests", &["", "gone"]),
    ("elsewhere", &["", "gone"]),
];

/// The files of a state. A file can be missing, and two can have changed places.
fn files_at(choices: &Choices) -> Vec<(&'static str, &'static str, String)> {
    let chosen = |name: &str| {
        let at = PARTS.iter().position(|(n, _)| *n == name).expect("a part");
        PARTS[at].1[choices[at] % PARTS[at].1.len()]
    };
    let fill = |text: &str| PARTS.iter().fold(text.to_owned(), |text, (name, _)| text.replace(&format!("@{name}@"), chosen(name)));
    let gone = [("no_extra", "/low/extra.rs"), ("no_more", "/top/more.rs"), ("no_tests", "/top/tests.rs")];
    let there = |path: &str| !gone.iter().any(|(slot, file)| *file == path && chosen(slot) == "gone");
    let mut files: Vec<_> = SHAPES.iter().filter(|(p, ..)| there(p)).map(|(p, meta, text)| (*p, *meta, fill(text))).collect();
    if chosen("elsewhere") == "gone" {
        // A module's file where the other form of its path has it.
        for file in &mut files {
            if file.0 == "/low/deep/mod.rs" {
                file.0 = "/low/deep.rs";
            }
        }
    }
    files
}

fn loaded(files: &[(&'static str, &'static str, String)]) -> (Texts, impl std::ops::DerefMut<Target = super::Engine> + use<>) {
    let texts = files.iter().map(|(path, _, text)| ((*path).to_owned(), text.clone())).collect();
    let files: Vec<_> = files.iter().map(|(path, meta, text)| (*path, *meta, text.as_str())).collect();
    (texts, load(&files, 1))
}

fn shapes_agree(start: &Choices, edits: &[(usize, usize)]) -> Result<Seen, String> {
    let mut choices = start.clone();
    let (texts, mut engine) = loaded(&files_at(&choices));
    let (first, _) = build(&mut engine, &now(&texts, None));
    drop(engine);
    let (mut last, mut seen) = (first.clone(), Seen::default());
    for (n, &(slot, to)) in edits.iter().enumerate() {
        choices[slot] = to;
        let said = |e: String| format!("edit {n}, {} = {:?}: {e}", PARTS[slot].0, PARTS[slot].1[to % PARTS[slot].1.len()]);
        let (texts, mut engine) = loaded(&files_at(&choices));
        let (new, kept) = agrees(&last, &now(&texts, Some(&last)), &mut engine).map_err(said)?;
        agrees(&first, &now(&texts, Some(&first)), &mut engine).map_err(|e| format!("from the first index, {}", said(e)))?;
        seen.edits += 1;
        seen.kept += kept;
        seen.everything += usize::from(kept == 0);
        last = new;
    }
    Ok(seen)
}

#[test]
fn every_single_change_of_shape_agrees() {
    let mut wrong = Vec::new();
    for (slot, (_, texts)) in PARTS.iter().enumerate() {
        // From the first text to each other and back, so that what each brings also goes.
        let edits: Vec<(usize, usize)> = (1..texts.len()).flat_map(|to| [(slot, to), (slot, 0)]).collect();
        wrong.extend(shapes_agree(&vec![0; PARTS.len()], &edits).err());
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// Edits after some that the first texts don't have.
fn agree_after(start: &[(&str, usize)], edits: &[(&str, usize)]) {
    let part = |name: &str| PARTS.iter().position(|(n, _)| *n == name).expect("a part");
    let mut choices = vec![0; PARTS.len()];
    start.iter().for_each(|(name, to)| choices[part(name)] = *to);
    let edits: Vec<(usize, usize)> = edits.iter().map(|(name, to)| (part(name), *to)).collect();
    if let Err(e) = shapes_agree(&choices, &edits) {
        panic!("{e}");
    }
}

/// An import shows only beside an `impl` that isn't in the first texts.
#[test]
fn an_import_of_a_trait_reaches_who_calls_its_methods() {
    for import in ["lend_use", "near_use"] {
        let edits: Vec<(&str, usize)> = (1..4).flat_map(|to| [(import, to), (import, 0)]).collect();
        agree_after(&[("beside_for", 1)], &edits);
    }
}

/// The first index has the trait's other name, and the files of now have neither that nor what imported it.
#[test]
fn an_import_that_goes_with_the_name_of_its_trait_reaches_who_called_it() {
    agree_after(&[("beside_for", 1), ("near_use", 1)], &[("near_use", 0), ("near", 1)]);
}

/// Seen from the first index, the trait's method goes in the same change as the import that brought it in, a private or a public one.
#[test]
fn a_method_that_goes_with_the_import_of_its_trait_reaches_who_called_it() {
    for import in [1, 2] {
        agree_after(&[("beside_for", 2), ("lend_use", import)], &[("lend_use", 0), ("beside", 1)]);
    }
}

#[test]
fn an_import_that_leads_elsewhere_reaches_who_has_a_public_glob_of_it() {
    agree_after(&[("hand_on", 1)], &[("lend_through", 1), ("lend_through", 0), ("lend_through", 2)]);
}

#[test]
fn an_updated_index_is_a_new_one_after_changes_of_shape() {
    let (edits_run, kept, everything) = (Cell::new(0), Cell::new(0), Cell::new(0));
    let start = gens::vec(gens::usize_range(0..=5), PARTS.len()..=PARTS.len());
    let edits = gens::vec(gens::tuple((gens::usize_range(0..=PARTS.len() - 1), gens::usize_range(0..=5))), 1..=6);
    property((start, edits), |_cx, (start, edits): (Choices, Vec<(usize, usize)>)| match shapes_agree(&start, &edits) {
        Ok(seen) => {
            edits_run.set(edits_run.get() + seen.edits);
            kept.set(kept.get() + seen.kept);
            everything.set(everything.get() + seen.everything);
        }
        Err(e) => prop_assert!(false, "{e}"),
    })
    .runs(std::env::var("NAGZ_HIR_RUNS").map_or(60, |n| n.parse().expect("a number of runs")))
    .failure_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/target/tear-failures"))
    .slow_case_ms(None)
    // It waits for the tests that must be alone.
    .total_generation_timeout_ms(None)
    .check();
    eprintln!("{} edits, {} facts kept in all, {} edits kept none", edits_run.get(), kept.get(), everything.get());
    assert!(everything.get() * 2 < edits_run.get(), "most edits must keep something, or this shows nothing");
}

/// The shapes show something only if the lints have what to say about them, and if edits elsewhere change it.
#[test]
fn the_shapes_have_findings_that_edits_elsewhere_change() {
    let part = |name: &str| PARTS.iter().position(|(n, _)| *n == name).expect("a part");
    let found = |edits: &[(&str, usize)]| {
        let mut choices = vec![0; PARTS.len()];
        edits.iter().for_each(|(name, to)| choices[part(name)] = *to);
        lines(&loaded(&files_at(&choices)).1.check())
    };
    let in_inner = |edits: &[(&str, usize)], lint: &str| {
        found(edits).iter().filter(|f| f.starts_with("/low/deep/inner.rs") && f.contains(lint)).count()
    };
    // `Small` is `Copy` by its derive, in another file; `Wide` and `Two` have its size.
    let copies = (in_inner(&[], "clone_on_copy"), in_inner(&[("small_derive", 2)], "clone_on_copy"));
    assert!(copies.0 < copies.1, "{copies:?} {:#?}", found(&[("small_derive", 2)]));
    assert_eq!((in_inner(&[], "large_enum"), in_inner(&[("small_fields", 2)], "large_enum")), (1, 2));
    assert_ne!(in_inner(&[("reach", 1)], "unused_must_use"), in_inner(&[("reach", 2)], "unused_must_use"));
    assert!(in_inner(&[], "unwrap_used") > 0);
    let seen = |edits: &[(&str, usize)]| found(edits).iter().any(|f| f.starts_with("/low/lib.rs") && f.contains("unwrap_used"));
    assert!(seen(&[]) && !seen(&[("gives", 1)]));
    let picked = |edits: &[(&str, usize)]| found(edits).iter().any(|f| f.starts_with("/side/lib.rs:4") && f.contains("clone_on_copy"));
    assert!(picked(&[]) && !picked(&[("variant", 1)]));
    // Each line of `calls.rs` has a finding, or not, by an edit of `given.rs`; so has each enum of `taken.rs`.
    let at = |edits: &[(&str, usize)], place: &str| found(edits).iter().any(|f| f.starts_with(&format!("/low/{place}:")));
    let calls = [
        ("project", 1, [2, 3, 4, 10, 23, 26, 27, 28, 29].as_slice()),
        ("zero", 1, &[5]),
        ("rank", 1, &[6, 7, 8]),
        ("count", 2, &[9]),
        ("granted", 1, &[11]),
        ("gains", 1, &[13, 14, 15, 17]),
        ("foreign", 1, &[18, 19, 20, 21, 22]),
        ("makes", 1, &[25]),
        ("third", 1, &[30]),
    ];
    for (part, to, lines) in calls {
        for line in lines {
            let place = format!("calls.rs:{line}");
            assert_ne!(at(&[], &place), at(&[(part, to)], &place), "{part} {place}");
        }
    }
    let borrows = [
        ("takes", 1, 2),
        ("lent", 1, 3),
        ("kept", 1, 4),
        ("lend_own", 1, 5),
        ("lend_by_ref", 1, 10),
        ("also", 1, 6),
        ("beside_for", 1, 7),
        ("beside_for", 2, 7),
        ("lent", 1, 9),
    ];
    for (part, to, line) in borrows {
        let place = format!("borrows.rs:{line}");
        assert!(at(&[], &place) && !at(&[(part, to)], &place), "{part} {to} {place}");
    }
    assert!(at(&[], "borrows.rs:14") && !at(&[("lend_through", 1)], "borrows.rs:14"));
    assert!(!at(&[], "borrows.rs:19") && at(&[("reach_use", 1)], "borrows.rs:19"));
    assert!(at(&[], "borrows.rs:18") && !at(&[("weighs", 1)], "borrows.rs:18"));
    assert!(at(&[], "borrows.rs:16") && !at(&[("lend_through", 1)], "borrows.rs:16"));
    for line in [20, 21, 24, 28] {
        let place = format!("borrows.rs:{line}");
        assert!(at(&[], &place) && !at(&[("lend_through", 1)], &place), "{place}");
    }
    assert!(at(&[], "borrows.rs:32") && !at(&[("chain", 1)], "borrows.rs:32"));
    for line in [33, 34] {
        let place = format!("borrows.rs:{line}");
        assert!(at(&[], &place) && !at(&[("gated", 1)], &place), "{place}");
    }
    assert!(at(&[], "borrows.rs:36") && !at(&[("sorts", 1)], "borrows.rs:36"));
    let marked = [("beside_for", 2), ("beside", 1), ("lend_use", 1)];
    assert!(at(&marked[..2], "borrows.rs:8") && !at(&[marked[0], marked[2]], "borrows.rs:8"));
    let handed = [("hand_on", 1), ("lend_through", 1)];
    assert!(at(&handed[..1], "borrows.rs:23") && !at(&handed, "borrows.rs:23"));
    let near = [("beside_for", 1), ("near_use", 1)];
    assert!(at(&near[..1], "borrows.rs:26") && !at(&near, "borrows.rs:26"));
    assert!(!at(&[], "borrows.rs:27") && at(&[("shown_use", 1)], "borrows.rs:27"));
    let imported = [("beside_for", 1), ("lend_use", 1)];
    assert!(at(&imported[..1], "borrows.rs:8") && !at(&imported, "borrows.rs:8"));
    for (part, line) in [("length", 13), ("count", 14), ("moved", 15)] {
        let place = format!("taken.rs:{line}");
        assert!(!at(&[], &place) && at(&[(part, 1)], &place), "{part} {place}");
    }
}
