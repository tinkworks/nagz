//! `borrowed_box` and `linkedlist`, which clippy finds in the types of a crate's code: those of a function's signature, a
//! `const`, a `static`, a field, an associated `type` with a default and, in a body, of a `let` and of a closure's
//! signature.
//!
//! clippy's walk is `Types::check_ty` (`clippy_lints/src/types/mod.rs`): a type too complex for `type_complexity` is left
//! there; a path is looked at by the lints for `Box<Vec<_>>`, `Rc<Rc<_>>` and the like first, which end the walk of what
//! they report, and by `linkedlist` unless the item is exported and `avoid-breaking-exported-api` is on; a reference by
//! `borrowed_box`; the rest of what holds a type (`[T]`, `(T, U)`, `*const T`, a path's arguments) is walked. A body's
//! types, which a `let` and a closure have, aren't walked into a path. The allocation lints and the `exported` that
//! clippy asks the compiler for aren't known here, so what they may give is left unsaid: see [`may_be_reported_instead`]
//! and [`Exported`].

use super::super::idioms::resolve::names_std_type;
use super::super::{Place, Sink, bare};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs};
use ra_ap_syntax::{SyntaxNode, TextSize};

/// Whether clippy may take an item for part of the crate's API.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Exported {
    /// It is not: it is private, or in a body.
    No,
    /// It may be: `pub`, and that the modules around it are `pub` or re-export it is for the crate to say.
    Maybe,
}

/// Where the types are, and what that says.
pub(super) struct Context<'a, 'p> {
    /// The node whose attributes set the level.
    pub node: &'a SyntaxNode,
    pub config: &'a Config,
    pub outside: Option<&'a Place<'p>>,
    /// Whether the item is exported, which is asked only where a `LinkedList` is.
    pub exported: &'a dyn Fn() -> Exported,
    /// A `let` or a closure's signature.
    pub in_body: bool,
}

impl Context<'_, '_> {
    /// Does clippy ask the lints on a path (`linkedlist` and the others)? Not for what is exported, when it is asked to
    /// keep the API as it is.
    fn changes_allowed(&self) -> bool {
        !self.config.items.avoid_breaking_exported_api || (self.exported)() == Exported::No
    }
}

/// The lints on `ty`, a type that a function's signature, a field, a `let`, a `const` or a `static` holds directly.
/// `parameter` says it is the type of a parameter.
pub(super) fn check(ctx: &Context<'_, '_>, ty: &ast::Type, parameter: bool, sink: &mut Sink<'_>) {
    if crate::complexity::score(ty, parameter) > ctx.config.type_complexity_threshold {
        return;
    }
    walk(ctx, ty, sink);
}

fn walk(ctx: &Context<'_, '_>, ty: &ast::Type, sink: &mut Sink<'_>) {
    let inside = |ty: Option<ast::Type>, sink: &mut Sink<'_>| {
        if let Some(ty) = ty {
            walk(ctx, &ty, sink);
        }
    };
    match ty {
        ast::Type::ParenType(t) => inside(t.ty(), sink),
        ast::Type::PathType(t) if !ctx.in_body => path(ctx, t, sink),
        ast::Type::RefType(t) => match borrowed_box(ctx, t, sink) {
            Verdict::Reported | Verdict::Unknown => {}
            Verdict::Not => inside(t.ty(), sink),
        },
        ast::Type::SliceType(t) => inside(t.ty(), sink),
        ast::Type::ArrayType(t) => inside(t.ty(), sink),
        ast::Type::PtrType(t) => inside(t.ty(), sink),
        ast::Type::TupleType(t) => t.fields().for_each(|f| walk(ctx, &f, sink)),
        _ => {}
    }
}

/// The type arguments of `segment`.
fn type_args(segment: &ast::PathSegment) -> impl Iterator<Item = ast::Type> {
    let args = segment.generic_arg_list().into_iter().flat_map(|l| l.generic_args());
    args.filter_map(|a| match a {
        ast::GenericArg::TypeArg(t) => t.ty(),
        _ => None,
    })
}

/// `ty` without the parentheses around it, which the compiler doesn't keep.
fn peeled(mut ty: ast::Type) -> Option<ast::Type> {
    while let ast::Type::ParenType(p) = ty {
        ty = p.ty()?;
    }
    Some(ty)
}

/// The name that a type of a path ends in.
fn last_name(ty: &ast::Type) -> Option<String> {
    let ast::Type::PathType(t) = ty else { return None };
    Some(bare(t.path()?.segment()?.name_ref()?.text()).to_string())
}

fn path(ctx: &Context<'_, '_>, ty: &ast::PathType, sink: &mut Sink<'_>) {
    let Some(path) = ty.path() else { return };
    let segments: Vec<ast::PathSegment> = std::iter::successors(Some(path.clone()), ast::Path::qualifier)
        .filter_map(|p| p.segment())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let Some(last) = segments.last() else { return };
    // `<T as Trait>::Name` is no path of its own: what it holds is walked.
    let qualified = segments.iter().any(|s| s.type_anchor().is_some());
    if !qualified {
        let name = last.name_ref().map(|n| bare(n.text()).to_string());
        let args: Vec<ast::Type> = type_args(last).filter_map(peeled).collect();
        if name.as_deref().is_some_and(|n| may_be_reported_instead(n, &args)) {
            return;
        }
        if name.as_deref() == Some("LinkedList") {
            let is_std = |p: &[String]| {
                matches!(p, [a, b, c] if matches!(a.as_str(), "std" | "alloc") && b == "collections" && c == "LinkedList")
                    || matches!(p, [a, b, c, d] if matches!(a.as_str(), "std" | "alloc") && b == "collections" && c == "linked_list" && d == "LinkedList")
            };
            if ctx.changes_allowed() && names_std_type(&path, ctx.node, ctx.outside, &is_std, None) {
                let message = "you seem to be using a `LinkedList`! Perhaps you meant some other data structure?";
                sink(Lint::Linkedlist, ctx.node, ty.syntax().text_range().start(), message.into());
            }
            // Reported, or not std's, or not known to be: what is in it isn't looked at.
            return;
        }
    }
    for segment in &segments {
        if let Some(anchor) = segment.type_anchor() {
            let mut types = anchor.syntax().children().filter_map(ast::Type::cast);
            if let Some(own) = types.next() {
                walk(ctx, &own, sink);
            }
            // The trait that it is taken as: its arguments are walked, and it is no type.
            if let Some(ast::Type::PathType(of)) = types.next() {
                for inner in of.path().iter().flat_map(|p| std::iter::successors(Some(p.clone()), ast::Path::qualifier)) {
                    inner.segment().iter().flat_map(type_args).for_each(|a| walk(ctx, &a, sink));
                }
            }
        }
        type_args(segment).for_each(|a| walk(ctx, &a, sink));
    }
}

/// Could one of the lints that clippy asks of a path before `linkedlist`, and after which it looks no further, report what
/// `name` with `args` is? `Box<Vec<T>>` and `Box<&T>` (`box_collection`, `redundant_allocation`), `Rc<Rc<T>>`
/// (`redundant_allocation`), `Rc<String>` (`rc_buffer`), `Rc<Mutex<T>>` (`rc_mutex`), `Vec<Box<T>>` (`vec_box`),
/// `Option<Option<T>>` (`option_option`) and `Cow<str, String>` (`owned_cow`). Some of them ask for the size of `T`, which
/// isn't known: they are taken to report when they may.
fn may_be_reported_instead(name: &str, args: &[ast::Type]) -> bool {
    let Some(first) = args.first() else { return false };
    let is_ref = matches!(first, ast::Type::RefType(_));
    let named = last_name(first);
    let named = named.as_deref().unwrap_or("");
    match name {
        "Box" => {
            is_ref
                || matches!(
                    named,
                    "HashMap"
                        | "Vec"
                        | "HashSet"
                        | "VecDeque"
                        | "LinkedList"
                        | "BTreeMap"
                        | "BTreeSet"
                        | "BinaryHeap"
                        | "String"
                        | "Rc"
                        | "Arc"
                        | "Box"
                )
        }
        "Rc" => is_ref || matches!(named, "Rc" | "Arc" | "Box" | "OsString" | "PathBuf" | "Vec" | "String" | "Mutex"),
        "Arc" => is_ref || matches!(named, "Rc" | "Arc" | "Box" | "OsString" | "PathBuf" | "Vec" | "String"),
        "Vec" => named == "Box",
        "Option" => named == "Option",
        "Cow" => matches!(named, "String" | "Vec" | "CString" | "OsString" | "PathBuf"),
        _ => false,
    }
}

/// What `borrowed_box` makes of a reference.
enum Verdict {
    Reported,
    /// Not `&Box<T>`: what is behind it is walked.
    Not,
    /// It may be, and isn't known: nothing is said of it or in it.
    Unknown,
}

/// `&Box<T>`: not `&mut`, and not of a `Box<dyn Any>`. The `Box` is one segment that is std's.
fn borrowed_box(ctx: &Context<'_, '_>, reference: &ast::RefType, sink: &mut Sink<'_>) -> Verdict {
    if reference.mut_token().is_some() {
        return Verdict::Not;
    }
    let Some(ast::Type::PathType(inner)) = reference.ty().and_then(peeled) else { return Verdict::Not };
    let Some(path) = inner.path() else { return Verdict::Not };
    let Some(segment) = path.segment() else { return Verdict::Not };
    let one = path.qualifier().is_none() && segment.coloncolon_token().is_none() && segment.type_anchor().is_none();
    if !one {
        return Verdict::Not;
    }
    let is_box = |p: &[String]| matches!(p, [a, b, c] if matches!(a.as_str(), "std" | "alloc") && b == "boxed" && c == "Box");
    if !names_std_type(&path, ctx.node, ctx.outside, &is_box, Some("Box")) {
        // A name that `Box` could be, which nothing here says is std's.
        let may_be = segment.name_ref().is_some_and(|n| bare(n.text()) == "Box");
        return if may_be { Verdict::Unknown } else { Verdict::Not };
    }
    if segment.parenthesized_arg_list().is_some() {
        return Verdict::Not;
    }
    // The first argument that is a type, and not `_`.
    let Some(argument) = type_args(&segment).filter_map(peeled).find(|t| !matches!(t, ast::Type::InferType(_))) else {
        return Verdict::Not;
    };
    match is_any(ctx, &argument) {
        Some(true) => return Verdict::Not,
        None => return Verdict::Unknown,
        Some(false) => {}
    }
    let start: TextSize = reference.syntax().text_range().start();
    sink(Lint::BorrowedBox, ctx.node, start, "you seem to be trying to use `&Box<T>`".into());
    Verdict::Reported
}

/// Is `ty` a trait object with std's `Any` among its bounds? `None` when a bound may be that and isn't known to be.
fn is_any(ctx: &Context<'_, '_>, ty: &ast::Type) -> Option<bool> {
    let is_any_path = |p: &[String]| matches!(p, [a, b, c] if a == "std" && b == "any" && c == "Any");
    let is_any = |path: &ast::Path| -> Option<bool> {
        if names_std_type(path, ctx.node, ctx.outside, &is_any_path, None) {
            return Some(true);
        }
        // Another name for it, which the crate's own `use` may give, isn't known.
        let named = path.segment().and_then(|s| s.name_ref()).is_some_and(|n| bare(n.text()) == "Any");
        (!named).then_some(false)
    };
    match ty {
        ast::Type::DynTraitType(d) => {
            let bounds = d.type_bound_list().into_iter().flat_map(|l| l.bounds());
            let mut unknown = false;
            for bound in bounds {
                let Some(ast::Type::PathType(t)) = bound.ty() else { continue };
                match t.path().and_then(|p| is_any(&p)) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => unknown = true,
                }
            }
            if unknown { None } else { Some(false) }
        }
        // Before edition 2021 a trait object needn't say `dyn`.
        ast::Type::PathType(t) => match t.path().and_then(|p| is_any(&p)) {
            Some(true) | None if ctx.config.edition < 2021 => None,
            _ => Some(false),
        },
        _ => Some(false),
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{found, places};
    use crate::{Config, Level, Lint, lint_source};

    fn boxed(text: &str) -> Vec<(u32, u32)> {
        places(Lint::BorrowedBox, text)
    }

    fn listed(text: &str) -> Vec<(u32, u32)> {
        places(Lint::Linkedlist, &format!("use std::collections::LinkedList;\n{text}"))
    }

    #[test]
    fn a_reference_to_a_box_is_reported_where_it_starts() {
        assert_eq!(boxed("fn f(x: &Box<u8>) {}"), [(1, 9)]);
        assert_eq!(boxed("fn f(x: &'a  Box<u8>) {}"), [(1, 9)]);
        assert_eq!(boxed("fn f(x: &&Box<u8>) {}"), [(1, 10)]);
        assert_eq!(boxed("fn f(x: &(Box<u8>)) {}"), [(1, 9)]);
        let message = found(Lint::BorrowedBox, "fn f(x: &Box<u8>) {}");
        assert_eq!(message, [(1, 9, "you seem to be trying to use `&Box<T>`".to_string())]);
    }

    #[test]
    fn it_is_not_for_a_mutable_reference_a_box_of_any_or_a_box_with_no_type() {
        assert_eq!(boxed("fn f(x: &mut Box<u8>) {}"), []);
        assert_eq!(boxed("use std::any::Any;\nfn f(x: &Box<dyn Any>, y: &Box<dyn Any + Send>) {}"), []);
        assert_eq!(boxed("fn f(x: &Box<dyn std::any::Any>) {}"), []);
        assert_eq!(boxed("fn f(x: &Box<dyn Fn()>) {}"), [(1, 9)]);
        assert_eq!(boxed("fn f(x: &Box) {}"), []);
        // `Any` that isn't known to be std's is left.
        assert_eq!(boxed("fn f(x: &Box<dyn Any>) {}"), []);
        assert_eq!(boxed("use a::Any;\nfn f(x: &Box<dyn Any>) {}"), []);
        assert_eq!(boxed("use std::any::Any as A;\nfn f(x: &Box<dyn A>) {}"), []);
    }

    #[test]
    fn the_box_is_std_s_and_a_single_name() {
        assert_eq!(boxed("fn f(x: &std::boxed::Box<u8>) {}"), []);
        assert_eq!(boxed("use std::boxed::Box as B;\nfn f(x: &B<u8>) {}"), [(2, 9)]);
        assert_eq!(boxed("use std::boxed::Box;\nfn f(x: &Box<u8>) {}"), [(2, 9)]);
        // Another `Box`, or one that a glob or a type parameter may give, is no clippy finding or isn't known to be.
        assert_eq!(boxed("struct Box<T>(T);\nfn f(x: &Box<u8>) {}"), []);
        assert_eq!(boxed("use other::Box;\nfn f(x: &Box<u8>) {}"), []);
        assert_eq!(boxed("use other::*;\nfn f(x: &Box<u8>) {}"), []);
        assert_eq!(boxed("fn f<Box>(x: &Box<u8>) {}"), []);
        assert_eq!(boxed("use std::collections::*;\nfn f(x: &Box<u8>) {}"), [(2, 9)]);
        assert_eq!(boxed("mod m { struct Box<T>(T); }\nfn f(x: &Box<u8>) {}"), [(2, 9)]);
        assert_eq!(boxed("fn g() { struct Box<T>(T); fn f(x: &Box<u8>) {} }"), []);
    }

    #[test]
    fn what_holds_a_type_is_walked() {
        for ty in
            ["Vec<&Box<u8>>", "Option<&Box<u8>>", "(&Box<u8>, u8)", "[&Box<u8>; 1]", "&[&Box<u8>]", "*const &Box<u8>", "&Box<Box<u8>>"]
        {
            assert_eq!(boxed(&format!("fn f(x: {ty}) {{}}")).len(), 1, "{ty}");
        }
        assert_eq!(boxed("fn f() -> &'static Box<u8> {}"), [(1, 11)]);
        for ty in ["impl Fn(&Box<u8>)", "fn(&Box<u8>)", "Box<dyn Fn(&Box<u8>)>", "&mut Box<u8>", "dyn Fn(&Box<u8>)"] {
            assert_eq!(boxed(&format!("fn f(x: {ty}) {{}}")), [], "{ty}");
        }
        assert_eq!(boxed("fn f(x: <Vec<&Box<u8>> as Trait>::Item) {}").len(), 1);
        assert_eq!(boxed("fn f(x: <T as Trait<&Box<u8>>>::Item) {}").len(), 1);
    }

    #[test]
    fn a_local_s_type_and_a_closure_s_are_walked_but_not_into_a_path() {
        assert_eq!(boxed("fn f() { let x: &Box<u8> = a; let y: (&Box<u8>,) = b; let z: Vec<&Box<u8>> = c; }").len(), 2);
        assert_eq!(boxed("fn f() { let c = |x: &Box<u8>| 1; let d = |x| -> &Box<u8> { y }; }").len(), 2);
        assert_eq!(listed("fn f() { let x: LinkedList<u8> = a; let c = |x: LinkedList<u8>| 1; }"), []);
    }

    #[test]
    fn the_types_of_what_an_item_holds_are_walked_but_not_a_trait_impl_s_or_a_foreign_one() {
        assert_eq!(boxed("struct S { a: &'static Box<u8> }").len(), 1);
        assert_eq!(boxed("struct S(&'static Box<u8>);").len(), 1);
        assert_eq!(boxed("enum E { A { a: &'static Box<u8> }, B(&'static Box<u8>) }").len(), 2);
        assert_eq!(boxed("const A: Option<&Box<u8>> = None; static B: Option<&Box<u8>> = None;").len(), 2);
        assert_eq!(
            boxed("trait T { fn f(x: &Box<u8>); fn g(x: &Box<u8>) {} const C: &'static Box<u8>; type X = &'static Box<u8>; }").len(),
            4
        );
        assert_eq!(boxed("impl S { fn f(x: &Box<u8>) {} const C: Option<&'static Box<u8>> = None; type X = &'static Box<u8>; }").len(), 2);
        assert_eq!(
            boxed("impl T for S { fn f(x: &Box<u8>) {} const C: Option<&'static Box<u8>> = None; fn g() { let x: &Box<u8>; } }").len(),
            1
        );
        assert_eq!(boxed("extern \"C\" { fn f(x: &Box<u8>); static S: &'static Box<u8>; }"), []);
        assert_eq!(boxed("type A = &'static Box<u8>;"), []);
        assert_eq!(boxed("async fn f(x: &Box<u8>) -> &'static Box<u8> {}").len(), 1);
        assert_eq!(boxed("fn f(self: &Box<Self>, x: u8) {}").len(), 1);
        assert_eq!(boxed("fn f(&self, x: u8) {}"), []);
    }

    #[test]
    fn a_type_that_is_too_complex_is_left_to_that_lint() {
        let long = "Vec<Vec<Vec<Vec<Vec<Vec<Vec<Vec<Vec<Vec<&Box<u8>>>>>>>>>>";
        assert_eq!(boxed(&format!("fn f(x: {long}) {{}}")), []);
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::BorrowedBox, Level::Warn);
        config.apply_clippy_toml("type-complexity-threshold = 1000").expect("valid");
        assert_eq!(lint_source(&format!("fn f(x: {long}) {{}}"), &config).len(), 1);
    }

    #[test]
    fn a_linked_list_is_std_s_in_a_type_that_the_crate_doesn_t_export() {
        assert_eq!(listed("fn f(x: LinkedList<u8>) {}"), [(2, 9)]);
        assert_eq!(listed("fn f() -> LinkedList<u8> {}"), [(2, 11)]);
        assert_eq!(listed("fn f(x: std::collections::LinkedList<u8>) {}"), [(2, 9)]);
        assert_eq!(listed("fn f(x: alloc::collections::linked_list::LinkedList<u8>) {}"), [(2, 9)]);
        assert_eq!(boxed("fn f(x: Vec<LinkedList<u8>>) {}"), []);
        assert_eq!(
            listed("fn f(x: Vec<LinkedList<u8>>, y: Option<LinkedList<u8>>, z: &LinkedList<u8>, w: (LinkedList<u8>, u8)) {}").len(),
            4
        );
        assert_eq!(listed("fn f(x: Rc<LinkedList<u8>>, y: Rc<RefCell<LinkedList<u8>>>, z: Arc<Mutex<LinkedList<u8>>>) {}").len(), 3);
        // It is not in `impl Trait`, in a bound, in a function pointer or a trait object.
        assert_eq!(listed("fn f(x: impl Into<LinkedList<u8>>, y: fn(LinkedList<u8>), z: Box<dyn Fn(LinkedList<u8>)>) {}"), []);
        assert_eq!(listed("fn f<T: Into<LinkedList<u8>>>(x: T) where T: Into<LinkedList<u8>> {}"), []);
        assert_eq!(listed("type A = LinkedList<u8>;\nfn f(x: A) {}"), []);
        // Nor in an `async fn`'s return.
        assert_eq!(listed("async fn f(x: LinkedList<u8>) -> LinkedList<u8> {}"), [(2, 15)]);
        // Nor a trait impl's.
        assert_eq!(listed("impl T for S { fn f(x: LinkedList<u8>) {} }"), []);
        // It isn't in a `LinkedList` of one.
        assert_eq!(listed("fn f(x: LinkedList<LinkedList<u8>>) {}"), [(2, 9)]);
        let message = found(Lint::Linkedlist, "use std::collections::LinkedList;\nfn f(x: LinkedList<u8>) {}");
        assert_eq!(message.len(), 1);
        assert_eq!(message[0].2, "you seem to be using a `LinkedList`! Perhaps you meant some other data structure?");
    }

    #[test]
    fn a_linked_list_is_std_s_when_it_is_known_to_be() {
        assert_eq!(places(Lint::Linkedlist, "fn f(x: LinkedList<u8>) {}"), []);
        assert_eq!(places(Lint::Linkedlist, "use other::LinkedList;\nfn f(x: LinkedList<u8>) {}"), []);
        assert_eq!(places(Lint::Linkedlist, "use std::collections::*;\nfn f(x: LinkedList<u8>) {}"), [(2, 9)]);
        // Under another name it isn't looked for.
        assert_eq!(places(Lint::Linkedlist, "use std::collections::LinkedList as L;\nfn f(x: L<u8>) {}"), []);
        assert_eq!(places(Lint::Linkedlist, "struct LinkedList<T>(T);\nfn f(x: LinkedList<u8>) {}"), []);
    }

    #[test]
    fn what_an_allocation_lint_may_report_ends_the_walk() {
        for ty in [
            "Box<LinkedList<u8>>",
            "Box<Vec<LinkedList<u8>>>",
            "Rc<Rc<LinkedList<u8>>>",
            "Option<Option<LinkedList<u8>>>",
            "Vec<Box<LinkedList<u8>>>",
            "Box<&LinkedList<u8>>",
            "Rc<Vec<LinkedList<u8>>>",
            "Cow<'a, Vec<LinkedList<u8>>>",
        ] {
            assert_eq!(listed(&format!("fn f(x: {ty}) {{}}")), [], "{ty}");
        }
        for ty in
            ["Box<Option<LinkedList<u8>>>", "Option<Vec<LinkedList<u8>>>", "Vec<Option<LinkedList<u8>>>", "Arc<Option<LinkedList<u8>>>"]
        {
            assert_eq!(listed(&format!("fn f(x: {ty}) {{}}")).len(), 1, "{ty}");
        }
    }

    #[test]
    fn an_item_that_the_crate_may_export_is_left_to_clippy_s_own_word() {
        // The lints that `avoid-breaking-exported-api` keeps from a type are not asked of what may be exported.
        assert_eq!(listed("pub fn f(x: LinkedList<u8>) {}"), []);
        assert_eq!(listed("pub static S: LinkedList<u8> = a;"), []);
        assert_eq!(listed("pub struct S { pub a: LinkedList<u8> }"), []);
        assert_eq!(listed("pub struct S { a: LinkedList<u8>, pub(crate) b: LinkedList<u8> }").len(), 2);
        assert_eq!(listed("pub(crate) fn f(x: LinkedList<u8>) {}").len(), 1);
        assert_eq!(listed("pub struct S; impl S { pub fn f(x: LinkedList<u8>) {} fn g(x: LinkedList<u8>) {} }").len(), 1);
        // A method of a type that isn't exported isn't.
        assert_eq!(listed("struct S; impl S { pub fn f(x: LinkedList<u8>) {} fn g(x: LinkedList<u8>) {} }").len(), 2);
        assert_eq!(listed("pub(crate) struct S; impl S { pub fn f(x: LinkedList<u8>) {} }").len(), 1);
        assert_eq!(listed("mod m { struct S; } impl S { pub fn f(x: LinkedList<u8>) {} }").len(), 0);
        assert_eq!(listed("pub trait T { fn f(x: LinkedList<u8>); }"), []);
        assert_eq!(listed("trait T { fn f(x: LinkedList<u8>); const C: LinkedList<u8>; }").len(), 2);
        assert_eq!(listed("pub enum E { A(LinkedList<u8>) }"), []);
        assert_eq!(listed("enum E { A(LinkedList<u8>) }").len(), 1);
        assert_eq!(listed("pub fn f() { fn g(x: LinkedList<u8>) {} }").len(), 1);
        // A constant of an `impl` isn't asked.
        assert_eq!(listed("pub struct S; impl S { pub const C: LinkedList<u8> = a; }").len(), 1);
        // `&Box<T>` is reported where it is exported.
        assert_eq!(boxed("pub fn f(x: &Box<u8>) {}").len(), 1);
        // The option says it may be changed.
        let mut config = Config::default();
        config.set(Lint::Linkedlist, Level::Warn);
        config.apply_clippy_toml("avoid-breaking-exported-api = false").expect("valid");
        assert_eq!(lint_source("use std::collections::LinkedList;\npub fn f(x: LinkedList<u8>) {}", &config).len(), 1);
        // And when it is still on, a function that is `pub` for nothing but an item in it is not.
        assert!(Config::default().apply_clippy_toml("avoid-breaking-exported-api = 1").is_err());
    }

    #[test]
    fn the_level_is_the_item_s() {
        assert_eq!(boxed("#[allow(clippy::borrowed_box)] fn f(x: &Box<u8>) {}"), []);
        assert_eq!(boxed("struct S { #[allow(clippy::borrowed_box)] a: &'static Box<u8>, b: &'static Box<u8> }").len(), 1);
        assert_eq!(boxed("fn f() { #[allow(clippy::borrowed_box)] let x: &Box<u8> = a; let y: &Box<u8> = b; }").len(), 1);
        assert_eq!(boxed("fn f(x: &Box<u8>) { #[allow(clippy::borrowed_box)] fn g(y: &Box<u8>) {} }").len(), 1);
    }
}
