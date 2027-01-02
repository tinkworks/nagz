//! `derive_partial_eq_without_eq` of clippy's `nursery` group: a `pub` type that derives `PartialEq` and could derive `Eq` too.
//!
//! Ported from clippy's `derive/derive_partial_eq_without_eq.rs` (rust-clippy at `rust-1.100.0`), a late pass that asks the compiler whether the type of each
//! field is an `Eq`. Here that is read where the field names a type of std's ([`ALWAYS`], [`OF_THEIR_ARGUMENTS`]) or one of the file.

use super::constructs::is_checked;
use super::definitions::type_at;
use super::impls::types::{args_of, derives_by_its_name as derives, is_primitive, parameters};
use super::options::facts::facts;
use super::restrictions::may_leave_out;
use super::scan::Demand;
use super::scope::{self, Own};
use super::{Name, Sink, Std, bare, is_rewritten, resolve, segments};
use crate::source::own_attrs;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility, VisibilityKind};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::DerivePartialEqWithoutEq];

const ANY: Demand = Demand::of(LINTS);

/// What this gets wrong, for [`Lint::gap`].
pub(crate) const GAP: &str = "a type with a field of another file's or another crate's type, of an associated type (`T::Item`), of a `dyn Trait` or of one of std's that isn't in this lint's list, \
     or with a field or a variant under a `cfg`; a type in the arguments of a macro, or that one writes, or under an attribute that may be a macro; a derive in a `cfg_attr`, or by another name that a `use` gives `PartialEq`; a type whose `impl Eq` is \
     in another file is reported, as is one whose `Eq` the derive of another crate writes; a `PartialEq`, `Eq`, `Box`, `Option`, `String` or `Vec` that a glob of the crate (`use super::*`) \
     gives is taken for std's";

/// The types of std's that are an `Eq` whatever they are given, by their last name.
const ALWAYS: &[&str] = &[
    "CStr",
    "CString",
    "Discriminant",
    "Duration",
    "ErrorKind",
    "ExitStatus",
    "FileType",
    "FpCategory",
    "FromUtf8Error",
    "Infallible",
    "Instant",
    "IpAddr",
    "Ipv4Addr",
    "Ipv6Addr",
    "Layout",
    "NonNull",
    "NonZeroI128",
    "NonZeroI16",
    "NonZeroI32",
    "NonZeroI64",
    "NonZeroI8",
    "NonZeroIsize",
    "NonZeroU128",
    "NonZeroU16",
    "NonZeroU32",
    "NonZeroU64",
    "NonZeroU8",
    "NonZeroUsize",
    "Ordering",
    "OsStr",
    "OsString",
    "ParseBoolError",
    "ParseFloatError",
    "ParseIntError",
    "Path",
    "PathBuf",
    "PhantomData",
    "PhantomPinned",
    "RangeFull",
    "SocketAddr",
    "SocketAddrV4",
    "SocketAddrV6",
    "String",
    "SystemTime",
    "ThreadId",
    "TryFromIntError",
    "TypeId",
    "Utf8Error",
];

/// Those that are one where the types that they are given are, with how many of these count.
const OF_THEIR_ARGUMENTS: &[(&str, usize)] = &[
    ("Arc", 1),
    ("BTreeMap", 2),
    ("BTreeSet", 1),
    ("Bound", 1),
    ("Box", 1),
    ("Cell", 1),
    ("Cow", 1),
    // A hasher is none of them: it only has to be one.
    ("HashMap", 2),
    ("HashSet", 1),
    ("LinkedList", 1),
    ("ManuallyDrop", 1),
    ("NonZero", 1),
    ("Option", 1),
    ("Poll", 1),
    ("Range", 1),
    ("RangeFrom", 1),
    ("RangeInclusive", 1),
    ("RangeTo", 1),
    ("RangeToInclusive", 1),
    ("Rc", 1),
    ("RefCell", 1),
    ("Result", 2),
    ("Reverse", 1),
    ("Saturating", 1),
    ("Vec", 1),
    ("VecDeque", 1),
    ("Wrapping", 1),
];

/// The types of the prelude that are taken for it where a glob may give another one of the name, with how many types they are given. An alias `Result` is
/// common, and so not among them.
const OF_THE_PRELUDE: &[(&str, usize)] = &[("Box", 1), ("Option", 1), ("String", 0), ("Vec", 1)];

/// The most fields that a tuple may have to be an `Eq`.
const LONGEST_TUPLE: usize = 12;

/// How many aliases a type is followed through.
const MOST_ALIASES: u32 = 8;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::ENUM | SyntaxKind::STRUCT)
}

/// Run the lint on the type `node`, which is in no macro's arguments.
pub(super) fn check(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    if !ANY.is_there() || !wants(node.kind()) {
        return;
    }
    let is_public = |v: ast::Visibility| matches!(v.kind(), VisibilityKind::Pub);
    if !ast::AnyHasVisibility::cast(node.clone()).and_then(|v| v.visibility()).is_some_and(is_public) {
        return;
    }
    let Some(start) = derives(node, Std::PartialEq) else { return };
    if may_be_an_eq(node) || is_rewritten(node) || !is_checked(node, config, None) {
        return;
    }
    let Some(fields) = fields_of(node) else { return };
    if fields.iter().all(|ty| is_eq(ty, MOST_ALIASES)) {
        sink(Lint::DerivePartialEqWithoutEq, node, start, "you are deriving `PartialEq` and can implement `Eq`".into());
    }
}

/// Has the type `node` an `Eq`, as far as the file shows: a derive, in a `cfg_attr` too, or an `impl` anywhere in the file for a type of its name?
fn may_be_an_eq(node: &SyntaxNode) -> bool {
    let names_it = |a: String| a.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == "Eq");
    if derives(node, Std::Eq).is_some() || own_attrs(node).any(names_it) {
        return true;
    }
    let Some(name) = ast::AnyHasName::cast(node.clone()).and_then(|n| n.name()) else { return true };
    let of_eq = |i: &ast::Impl| {
        let Some(ast::Type::PathType(of)) = i.trait_() else { return false };
        let is_named = of.path().and_then(|p| p.segment()?.name_ref()).is_some_and(|n| n.text() == "Eq");
        is_named || of.path().is_some_and(|p| super::which(&resolve(&p)) == Some(Std::Eq))
    };
    facts(node, None).impls.get(bare(name.text())).is_some_and(|all| all.iter().any(of_eq))
}

/// The types of all fields of the type `node`, those of its variants too. `None` where a `cfg` may leave one out, or where clippy leaves the type alone for
/// a `#[non_exhaustive]`.
fn fields_of(node: &SyntaxNode) -> Option<Vec<ast::Type>> {
    let is_left = |n: &SyntaxNode| own_attrs(n).any(|a| a.contains("non_exhaustive") || may_leave_out(&a));
    if own_attrs(node).any(|a| a.contains("non_exhaustive")) {
        return None;
    }
    let mut out = Vec::new();
    let mut lists: Vec<SyntaxNode> = node.children().collect();
    while let Some(list) = lists.pop() {
        for part in counted(list.children()) {
            let ty = match part.kind() {
                SyntaxKind::VARIANT => {
                    lists.extend(part.children());
                    None
                }
                SyntaxKind::RECORD_FIELD => Some(ast::RecordField::cast(part.clone())?.ty()?),
                SyntaxKind::TUPLE_FIELD => Some(ast::TupleField::cast(part.clone())?.ty()?),
                _ => continue,
            };
            if is_left(&part) {
                return None;
            }
            out.extend(ty);
        }
    }
    Some(out)
}

/// Is `ty` surely an `Eq`, where each type parameter around it is one?
fn is_eq(ty: &ast::Type, fuel: u32) -> bool {
    let of = |ty: Option<ast::Type>| ty.is_some_and(|ty| is_eq(&ty, fuel));
    match ty {
        // Two pointers are compared by where they point.
        ast::Type::FnPtrType(_) | ast::Type::NeverType(_) | ast::Type::PtrType(_) => true,
        ast::Type::ForType(ty) => of(ty.ty()),
        ast::Type::ArrayType(ty) => of(ty.ty()),
        ast::Type::ParenType(ty) => of(ty.ty()),
        ast::Type::RefType(ty) => of(ty.ty()),
        ast::Type::SliceType(ty) => of(ty.ty()),
        ast::Type::TupleType(ty) => ty.fields().count() <= LONGEST_TUPLE && ty.fields().all(|ty| is_eq(&ty, fuel)),
        ast::Type::PathType(path) => path.path().is_some_and(|path| is_eq_by_name(ty, &path, fuel)),
        _ => false,
    }
}

/// [`is_eq`], of the type `ty` that is the path `path`.
fn is_eq_by_name(ty: &ast::Type, path: &ast::Path, fuel: u32) -> bool {
    if is_primitive(ty) {
        return !matches!(path.to_string().as_str(), "f32" | "f64");
    }
    let Some(names) = segments(path) else { return false };
    let arguments = args_of(path);
    let types: Vec<ast::Type> = arguments.iter().filter_map(|a| if let ast::GenericArg::TypeArg(a) = a { a.ty() } else { None }).collect();
    let own = scope::own(&names[0], path.syntax());
    match &own {
        Own::Parameter => return names.len() == 1,
        Own::Item(item) if names.len() == 1 && item.kind() == SyntaxKind::TYPE_ALIAS => {
            let of = ast::TypeAlias::cast(item.clone()).filter(|_| parameters(item).is_empty()).and_then(|a| a.ty());
            return fuel > 0 && of.is_some_and(|of| is_eq(&of, fuel - 1));
        }
        _ => {}
    }
    let only_a_glob_may_give_it = matches!(own, Own::Nothing { globs: true }) && names.len() == 1;
    if only_a_glob_may_give_it && let Some((_, count)) = OF_THE_PRELUDE.iter().find(|(name, _)| *name == names[0]) {
        return types.len() == *count && types.iter().all(|ty| is_eq(ty, fuel));
    }
    if let Name::Foreign(at) = resolve(path) {
        let [krate, modules @ .., name] = at.as_slice() else { return false };
        if !matches!(krate.as_str(), "alloc" | "core" | "std") || modules.is_empty() {
            return false;
        }
        // `io::Result` is an alias that leaves one of its types out.
        if name == "Result" && modules != ["result"] {
            return false;
        }
        let counted = OF_THEIR_ARGUMENTS.iter().find(|(of, _)| of == name).map(|(_, count)| *count);
        return ALWAYS.contains(&name.as_str())
            || counted.is_some_and(|count| types.len() >= count && types[..count].iter().all(|ty| is_eq(ty, fuel)));
    }
    let Some(item) = type_at(&names, path.syntax()) else { return false };
    // Its derive asks that each of its parameters is one too. One that is left out has its default, which isn't read here.
    let asked = parameters(&item).iter().filter(|p| !p.starts_with('\'')).count();
    let given = arguments.iter().filter(|a| !matches!(a, ast::GenericArg::LifetimeArg(_))).count();
    derives(&item, Std::Eq).is_some() && given == asked && types.iter().all(|ty| is_eq(ty, fuel))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    // The places and the answers in these tests are clippy 1.100.1's (2027-01-01).

    fn count(text: &str) -> usize {
        places(Lint::DerivePartialEqWithoutEq, text).len()
    }

    #[test]
    fn the_place_is_the_derive_s_name() {
        let message = "you are deriving `PartialEq` and can implement `Eq`".to_string();
        assert_eq!(found(Lint::DerivePartialEqWithoutEq, "#[derive(Debug, PartialEq)]\npub struct S;"), [(1, 17, message)]);
        assert_eq!(places(Lint::DerivePartialEqWithoutEq, "#[derive(std::cmp::PartialEq)]\npub enum E { A, B(u8) }"), [(1, 10)]);
    }

    #[test]
    fn the_type_of_each_field_has_to_be_an_eq() {
        let all = "use std::borrow::Cow;\nuse std::collections::HashMap;\nuse std::{fmt, io, time::Duration};\n#[derive(PartialEq, Eq)]\nstruct Is<T>(T);\n#[derive(PartialEq)]\nstruct IsNot;\ntype Name = String;\ntype Number = f32;\n";
        for (ty, is_found) in [
            ("u8", true),
            ("f32", false),
            ("&'static [char; 2]", true),
            ("&'static [f64]", false),
            ("(u8, String)", true),
            ("(u8, f32)", false),
            ("Option<Box<str>>", true),
            ("Option<f32>", false),
            ("Result<u8, String>", true),
            ("Result<u8, f32>", false),
            ("HashMap<String, Vec<u8>>", true),
            ("HashMap<String, f32>", false),
            ("Cow<'static, str>", true),
            ("Duration", true),
            ("std::time::Instant", true),
            ("io::ErrorKind", true),
            ("std::marker::PhantomData<f32>", true),
            ("*const f32", true),
            ("fn(f32) -> f32", true),
            ("Is<u8>", true),
            ("Is<f32>", false),
            ("IsNot", false),
            ("Name", true),
            ("Number", false),
            ("Box<dyn Other>", false),
            ("other::Type", false),
        ] {
            assert_eq!(count(&format!("{all}#[derive(PartialEq)]\npub struct S {{ a: u8, b: {ty} }}")) == 1, is_found, "{ty}");
        }
    }

    #[test]
    fn a_parameter_is_one_as_the_derive_would_ask_for_it() {
        assert_eq!(count("#[derive(PartialEq)]\npub struct S<T, U: PartialEq>(T, Vec<U>);"), 1);
        assert_eq!(count("#[derive(PartialEq)]\npub struct S<T: Iterator>(T::Item);"), 0);
    }

    #[test]
    fn a_glob_gives_no_other_name_of_the_prelude() {
        let globs = "pub use Direction::*;\nuse super::*;\n";
        for (ty, is_found) in
            [("u8", true), ("Option<Vec<String>>", true), ("Box<f32>", false), ("Result<u8, u8>", false), ("Other", false)]
        {
            assert_eq!(count(&format!("{globs}#[derive(PartialEq)]\npub enum Direction {{ Left({ty}), Right }}")) == 1, is_found, "{ty}");
        }
        assert_eq!(count(&format!("{globs}use other::PartialEq;\n#[derive(PartialEq)]\npub struct S;")), 0);
    }

    #[test]
    fn what_has_an_eq_or_is_private_is_left_alone() {
        for (text, is_found) in [
            ("#[derive(PartialEq, Eq)]\npub struct S;", false),
            ("#[derive(PartialEq)]\n#[derive(Eq)]\npub struct S;", false),
            ("#[derive(PartialEq)]\npub struct S;\nimpl Eq for S {}", false),
            ("#[derive(PartialEq)]\npub struct S<T>(T);\nmod m { impl<T: Copy> Eq for super::S<T> {} }", false),
            ("#[derive(PartialEq)]\nstruct S;", false),
            ("#[derive(PartialEq)]\npub(crate) struct S;", false),
            ("#[derive(PartialEq)]\n#[non_exhaustive]\npub struct S;", false),
            ("#[derive(PartialEq)]\npub enum E { #[non_exhaustive] A }", false),
            ("pub struct S;\nimpl PartialEq for S { fn eq(&self, _: &S) -> bool { true } }", false),
            ("mod m {\n#[derive(PartialEq)]\npub struct S;\n}", true),
            ("fn f() {\n#[derive(PartialEq)]\npub struct S;\n}", true),
            ("#[derive(PartialEq)]\npub struct S(Option<Box<S>>);", false),
        ] {
            assert_eq!(count(text) == 1, is_found, "{text}");
        }
    }
}
