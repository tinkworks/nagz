//! `pointer_format` of clippy's `restriction` group: a format string that writes a pointer, by `{:p}` or by the `Debug` of one.
//!
//! Ported from `format_args.rs` in clippy (rust-clippy at `rust-1.100.0`), a late pass. `{:p}` needs no type. For `{:?}` the type of the value is read as far as it is
//! written ([`super::options::ty`]).

use super::arguments::{OwnMacros, name_and_tree};
use super::constructs::is_checked;
use super::idioms::print::{Shown, is_argument, shown};
use super::options::ty::{Cx, Ty};
use super::restrictions::is_built;
use super::scan::wanted;
use super::{Place, bare};
use crate::source::own_attrs;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{Direction, GreenNode, NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use std::ops::Deref;

const LINT: Lint = Lint::PointerFormat;

/// What the lint says.
pub(super) const MESSAGE: &str = "pointer formatting detected";

/// Is the lint on?
pub(super) fn is_on() -> bool {
    wanted(LINT)
}

/// Does clippy read the format string of std's macro `name`? It leaves out `todo!`, `unimplemented!` and `unreachable!`.
fn is_read(name: &str) -> bool {
    matches!(
        name,
        "assert"
            | "assert_eq"
            | "assert_ne"
            | "debug_assert"
            | "debug_assert_eq"
            | "debug_assert_ne"
            | "eprint"
            | "eprintln"
            | "format"
            | "format_args"
            | "panic"
            | "print"
            | "println"
            | "write"
            | "writeln"
    )
}

/// May the call of `name` with the arguments `tree` have a finding: in a format string of its own, and in one of a call in its arguments? It only looks at the
/// green tree: most strings have no such placeholder.
pub(super) fn may_find(name: &str, tree: &SyntaxNode) -> (bool, bool) {
    let (mut own, mut inner) = (false, false);
    for child in tree.green().children() {
        match child {
            NodeOrToken::Node(node) => inner = inner || has_one(node),
            NodeOrToken::Token(token) => own = own || (token.kind().0 == STRING && is_one(token.text())),
        }
    }
    (own && is_read(name), inner)
}

const STRING: u16 = SyntaxKind::STRING as u16;

/// Has the string `text` what may be a placeholder that writes a pointer?
fn is_one(text: &str) -> bool {
    ["p}", "?}", "p }", "? }"].iter().any(|end| text.contains(end))
}

/// Has the tree `node` such a string? A tree nests no deeper than [`crate::nesting`] lets it.
fn has_one(node: &<GreenNode as Deref>::Target) -> bool {
    node.children().any(|child| match child {
        NodeOrToken::Node(node) => has_one(node),
        NodeOrToken::Token(token) => token.kind().0 == STRING && is_one(token.text()),
    })
}

/// Where the format string of `wrapper`, the arguments of `call`, has a placeholder that writes a pointer. `place` is the call, and `format` says which of the
/// arguments is the string.
pub(super) fn found(
    call: &SyntaxNode,
    wrapper: &ast::CallExpr,
    place: &Place<'_>,
    format: usize,
    config: &Config,
    own: &OwnMacros<'_>,
) -> Vec<TextSize> {
    if own.is_within() || is_hidden(call, place.outside) {
        return Vec::new();
    }
    let is_a_pointer = |ty: Ty, cx: &Cx<'_>| writes_a_pointer(&ty, cx, config, &mut Vec::new());
    let shows_one = |what: Shown| match what {
        Shown::Pointer => true,
        Shown::Value(value) => {
            let cx = Cx::new(value.syntax(), Some(place)).exact(own).with_pointers();
            is_a_pointer(cx.expr(&value), &cx)
        }
        Shown::Variable(name) => {
            let cx = Cx::new(call, place.outside).exact(own).with_pointers();
            is_a_pointer(cx.variable(&name), &cx)
        }
    };
    let found: Vec<TextSize> = shown(wrapper, format).into_iter().filter_map(|(at, what)| shows_one(what).then_some(at)).collect();
    if found.is_empty() || !is_checked(call, config, place.outside) { Vec::new() } else { found }
}

/// Is `call`, the whole of an argument of the macro call `outside`, one that clippy sees none of? That is what most of std's macros format or keep: not what an
/// `assert_eq!` compares or a `write!` writes to, and nothing that `assert!` and `panic!` are given.
fn is_hidden(call: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    if !is_argument(call, outside) {
        return false;
    }
    let Some(place) = outside else { return false };
    let name = name_and_tree(place.call).map(|(name, _)| bare(name.text()).to_string());
    if name.is_some_and(|n| matches!(n.as_str(), "assert" | "debug_assert" | "panic")) {
        return false;
    }
    // Which argument it is.
    let whole = call.ancestors().take_while(|n| n.kind() != SyntaxKind::ARG_LIST).last();
    let before = whole.filter(|w| w.parent().is_some()).map(|w| counted(w.siblings(Direction::Prev)).skip(1).count());
    place.format.zip(before).is_none_or(|(format, before)| before >= format)
}

/// Does the `Debug` of a `ty` write a pointer: is it one, or something made of one whose `Debug` is derived? `seen` has the types of the file that are being looked
/// into.
fn writes_a_pointer(ty: &Ty, cx: &Cx<'_>, config: &Config, seen: &mut Vec<String>) -> bool {
    match ty {
        Ty::Raw | Ty::Fn => true,
        // The `Debug` of a `Vec`, a `Box` or an `Rc` is written by hand.
        Ty::Ref(of, _) | Ty::Slice(of) | Ty::Array(of, _) | Ty::Option(of) | Ty::Result(of) | Ty::Sure(of) => {
            writes_a_pointer(of, cx, config, seen)
        }
        Ty::Tuple(all) => all.iter().any(|ty| writes_a_pointer(ty, cx, config, seen)),
        Ty::Adt(name) => {
            if seen.contains(name) {
                return false;
            }
            let Some(item) = cx.facts.adt(name).cloned().filter(derives_debug) else { return false };
            seen.push(name.clone());
            let fields = counted(item.descendants()).filter_map(|n| match n.kind() {
                SyntaxKind::RECORD_FIELD => ast::RecordField::cast(n)?.ty(),
                SyntaxKind::TUPLE_FIELD => ast::TupleField::cast(n)?.ty(),
                _ => None,
            });
            fields.into_iter().any(|field| {
                let inner = cx.about(field.syntax());
                // One that a `cfg` leaves out, or its variant, isn't there to clippy.
                is_built(field.syntax(), config, None) && writes_a_pointer(&inner.ty(&field), &inner, config, seen)
            })
        }
        _ => false,
    }
}

/// Is there a `Debug` in a `derive` on `item`?
fn derives_debug(item: &SyntaxNode) -> bool {
    own_attrs(item).any(|a| {
        let list = a.strip_prefix("derive(").and_then(|a| a.strip_suffix(')'));
        list.is_some_and(|l| l.split(',').any(|path| bare(path.rsplit("::").next().unwrap_or_default().trim()) == "Debug"))
    })
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "for `{:?}` the type is known where the file writes it: a value of a type or a function of another file is missed, and so is one that a pattern takes apart, the error of a `Result`, a parameter of a \
     type that is given a pointer, and an alias with parameters; a call that a macro writes or that is in the arguments of one that isn't std's, one of a macro with `#[clippy::format_args]`, and code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    /// The columns of the findings in the statement `text` of a function with the parameters `parameters`, below `items`.
    fn columns(items: &str, parameters: &str, text: &str) -> Vec<u32> {
        let found = places(Lint::PointerFormat, &format!("{items}\nfn f({parameters}) {{\n{text}\n}}\n"));
        found.into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn the_pointer_trait_is_found_whatever_is_given() {
        for (text, want) in [
            ("println!(\"{:p}\", a);", vec![11]),
            ("println!(\"{a:p}\");", vec![11]),
            ("println!(\"{0:p} {0:p}\", a);", vec![11, 17]),
            ("println!(\"\\t{:p}\", a);", vec![13]),
            ("println!(\"é{:p}\", a);", vec![12]),
            ("println!(r#\"{:p}\"#, a);", vec![13]),
            ("println!(\"{:#p} {:>20p} {:w$p}\", a, a, a);", vec![11, 17, 25]),
            ("let s = format!(\"{:p}\", a);", vec![18]),
            ("write!(s, \"{:p}\", a);", vec![12]),
            ("assert!(w == 1, \"{:p}\", a);", vec![18]),
            ("assert_eq!(w, 1, \"{:p}\", a);", vec![19]),
            ("panic!(\"{:p}\", a);", vec![9]),
            ("println!(\"{}\", { println!(\"{:p}\", a); 1 });", vec![28]),
            ("println!(\"{}\", format!(\"{:p}\", a));", vec![]),
            ("println!(\"{}\", format!(\"{:p}\", a).len());", vec![25]),
            ("dbg!(format!(\"{:p}\", a));", vec![]),
            ("vec![format!(\"{:p}\", a)];", vec![]),
            ("assert_eq!(\"\", format!(\"{:p}\", a));", vec![25]),
            ("assert_eq!(1, 1, \"{}\", format!(\"{:p}\", a));", vec![]),
            ("assert!(w, \"{}\", format!(\"{:p}\", a));", vec![27]),
            ("panic!(\"{}\", format!(\"{:p}\", a));", vec![23]),
            ("writeln!(format!(\"{:p}\", a), \"{}\", 1);", vec![19]),
            ("writeln!(w, \"{}\", format!(\"{:p}\", a));", vec![]),
            ("todo!(\"{:p}\", a);", vec![]),
            ("println!(\"{{:p}}\");", vec![]),
            ("println!(\"{}\", a);", vec![]),
            ("mine!(\"{:p}\", a);", vec![]),
        ] {
            assert_eq!(columns("", "a: &u8", text), want, "{text}");
        }
    }

    #[test]
    fn debug_is_found_by_the_type() {
        let of = |ty: &str| columns("", &format!("a: {ty}"), "println!(\"{:?}\", a);").len();
        for ty in [
            "*const u8",
            "&*mut u8",
            "fn(u8) -> u8",
            "&[*const u8]",
            "[*const u8; 2]",
            "Option<*const u8>",
            "Result<*const u8, u8>",
            "(u8, *const u8)",
        ] {
            assert_eq!(of(ty), 1, "{ty}");
        }
        for ty in ["u8", "Vec<*const u8>", "Box<*const u8>", "Option<u8>", "(u8, u8)", "T"] {
            assert_eq!(of(ty), 0, "{ty}");
        }
        for value in ["&raw const b", "b as *const u8", "\"a\".as_ptr()", "std::ptr::null::<u8>()"] {
            assert_eq!(columns("", "", &format!("let a = {value};\nprintln!(\"{{a:?}} {{:x?}}\", a);")), [11, 17], "{value}");
        }
    }

    #[test]
    fn a_derived_debug_writes_the_pointers_in_it() {
        let of = |items: &str| columns(items, "a: A", "println!(\"{:?}\", a);").len();
        assert_eq!(of("#[derive(Debug)] struct A { p: *const u8 }"), 1);
        assert_eq!(of("#[derive(Clone, std::fmt::Debug)] struct A(B);\n#[derive(Debug)] struct B(*const u8);"), 1);
        assert_eq!(of("#[derive(Debug)] enum A { X(fn()), Y }"), 1);
        assert_eq!(of("struct A { p: *const u8 }\nimpl Debug for A {}"), 0);
        assert_eq!(of("#[derive(Debug)] struct A { a: Option<Box<A>> }"), 0);
        assert_eq!(of("#[derive(Debug)] struct A { a: Option<&'static A> }"), 0);
    }

    #[test]
    fn a_field_that_a_cfg_leaves_out_writes_none() {
        let of = |items: &str| columns(items, "a: A", "println!(\"{:?}\", a);").len();
        assert_eq!(of("#[derive(Debug)] struct A { #[cfg(all())] p: *const u8 }"), 1);
        assert_eq!(of("#[derive(Debug)] struct A { #[cfg(any())] p: *const u8, n: u8 }"), 0);
        assert_eq!(of("#[derive(Debug)] struct A(#[cfg(any())] *const u8, u8);"), 0);
        assert_eq!(of("#[derive(Debug)] enum A { #[cfg(any())] X(*const u8), Y { n: u8 } }"), 0);
        assert_eq!(of("#[derive(Debug)] enum A { #[cfg(any())] X(*const u8), Y { p: *const u8 } }"), 1);
    }
}
