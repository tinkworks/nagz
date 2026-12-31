//! How a name is written: `non_camel_case_types`, `non_snake_case` and `non_upper_case_globals`, three of rustc's own lints ([`LINTS`]).
//!
//! Ported from `compiler/rustc_lint/src/nonstandard_style.rs` of rustc 1.100.1. The first is an early pass there and the others are late ones,
//! which ask of a name in a pattern whether it is new: [`reading`] says what this goes by. A module in a file of its own has the levels of
//! that file too, so [`crate::module_files`] looks at its name.

use super::arguments::{self, OwnMacros};
use super::scan::{file_number, names};
use super::{Place, Sink, bare};
use crate::source::{cfg_attr, in_extern_block, in_trait_impl, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, AstToken, HasName};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::rc::Rc;

type Green = <GreenNode as Deref>::Target;

pub(super) const LINTS: &[Lint] = &[Lint::NonCamelCaseTypes, Lint::NonSnakeCase, Lint::NonUpperCaseGlobals];

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    let of_types = matches!(kind, K::ENUM | K::STRUCT | K::TRAIT | K::TYPE_ALIAS | K::TYPE_PARAM | K::UNION | K::VARIANT);
    of_types
        || matches!(kind, K::CONST | K::CONST_PARAM | K::FN | K::IDENT_PAT | K::LIFETIME_PARAM | K::MODULE | K::RECORD_FIELD | K::STATIC)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !wants(node.kind()) {
        return;
    }
    // Read off the green tree: nearly every name is as it should be, and then no node is made.
    let Some(text) = name_of(node.green()) else { return };
    let found = match node.kind() {
        K::ENUM | K::STRUCT | K::TRAIT | K::TYPE_ALIAS | K::TYPE_PARAM | K::UNION | K::VARIANT => {
            if is_upper_camel_case(text) || !config.on.has(Lint::NonCamelCaseTypes) {
                return;
            }
            type_sort(node).map(|sort| (Lint::NonCamelCaseTypes, sort))
        }
        K::CONST | K::CONST_PARAM | K::STATIC => {
            if is_upper_case(text) {
                return;
            }
            global_sort(node).map(|sort| (Lint::NonUpperCaseGlobals, sort))
        }
        K::IDENT_PAT => {
            if is_snake_case(text) && !(names().odd_constant && odd_constants(outside.map_or(node, |p| p.outermost())).contains(text)) {
                return;
            }
            pattern(node, text, own, outside)
        }
        _ => {
            if is_snake_case(text) {
                return;
            }
            snake_sort(node).map(|sort| (Lint::NonSnakeCase, sort))
        }
    };
    if let Some((lint, sort)) = found.filter(|(lint, _)| config.on.has(*lint)) {
        let case = match lint {
            Lint::NonCamelCaseTypes => "an upper camel case",
            Lint::NonSnakeCase => "a snake case",
            _ => "an upper case",
        };
        let Some(start) = node.children().find(|n| is_name(n.kind() as u16)).map(|n| n.text_range().start()) else { return };
        sink(lint, node, start, format!("{sort} `{text}` should have {case} name").into());
    }
}

/// The name that the node `green` declares, without its `r#`.
fn name_of(green: &Green) -> Option<&str> {
    let name = green.children().filter_map(NodeOrToken::into_node).find(|n| is_name(n.kind().0))?;
    name.children().next()?.into_token().map(|t| bare(t.text()))
}

/// Has the constant `green` a name that isn't in upper case?
pub(super) fn is_odd_constant(green: &Green) -> bool {
    name_of(green).is_some_and(|name| !is_upper_case(name))
}

/// Is `kind` that of the node of a name, as a number?
fn is_name(kind: u16) -> bool {
    kind == SyntaxKind::NAME as u16 || kind == SyntaxKind::LIFETIME as u16
}

/// The names of the constants, in the whole file that `node` is in, that aren't in upper case. Few files have one, which
/// [`super::scan`] says.
fn odd_constants(node: &SyntaxNode) -> Rc<HashSet<String>> {
    thread_local! {
        static LAST: RefCell<Option<(u64, Rc<HashSet<String>>)>> = const { RefCell::new(None) };
    }
    let file = file_number();
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if let Some((_, names)) = last.as_ref().filter(|(number, _)| *number == file) {
            return names.clone();
        }
        let root = node.ancestors().last().unwrap_or_else(|| node.clone());
        let constants = super::walk::nodes(&root, |kind| kind == SyntaxKind::CONST).filter_map(ast::Const::cast);
        let odd = constants.filter_map(|c| Some(bare(c.name()?.text()).to_string())).filter(|name| !is_upper_case(name)).collect();
        let names = Rc::new(odd);
        *last = Some((file, Rc::clone(&names)));
        names
    })
}

/// Can the token have one of these lints find something in the arguments of a macro of std's? `solid` is the kind of the token
/// before it that is no space. A function, a constant or a static there is looked at for other lints too.
pub(super) fn may_matter(kind: SyntaxKind, text: &str, solid: SyntaxKind) -> bool {
    use SyntaxKind as K;
    match kind {
        K::ENUM_KW | K::MOD_KW | K::STRUCT_KW | K::TRAIT_KW | K::TYPE_KW => true,
        K::IDENT => {
            let text = bare(text);
            !is_snake_case(text)
                && (text.trim_start_matches('_').starts_with(char::is_lowercase)
                    || matches!(solid, K::LET_KW | K::MUT_KW | K::PIPE | K::REF_KW))
        }
        _ => false,
    }
}

/// What rustc calls the type that `node` declares, if it looks at its name.
fn type_sort(node: &SyntaxNode) -> Option<&'static str> {
    use SyntaxKind as K;
    let sort = match node.kind() {
        K::VARIANT => return Some("variant"),
        K::TYPE_PARAM => return Some("type parameter"),
        K::TRAIT => "trait",
        K::TYPE_ALIAS => match node.parent()?.kind() {
            K::EXTERN_ITEM_LIST => return None,
            // One in an `impl` is the trait's, which has the finding.
            K::ASSOC_ITEM_LIST => return (node.parent()?.parent()?.kind() == K::TRAIT).then_some("associated type"),
            _ => "type",
        },
        _ => "type",
    };
    (!has_attr(node, is_repr_c)).then_some(sort)
}

/// What rustc calls the constant or the static that `node` declares, if it looks at its name.
fn global_sort(node: &SyntaxNode) -> Option<&'static str> {
    use SyntaxKind as K;
    match node.kind() {
        K::CONST_PARAM => Some("const parameter"),
        K::STATIC => (!in_extern_block(node) && !has_attr(node, is_no_mangle)).then_some("static variable"),
        _ if node.parent()?.kind() != K::ASSOC_ITEM_LIST => Some("constant"),
        _ => (!in_trait_impl(node)).then_some("associated constant"),
    }
}

/// What rustc calls what `node`, no pattern, gives a name that should be in snake case, if it looks at that.
fn snake_sort(node: &SyntaxNode) -> Option<&'static str> {
    use SyntaxKind as K;
    match node.kind() {
        K::LIFETIME_PARAM => Some("lifetime"),
        K::RECORD_FIELD => Some("structure field"),
        K::MODULE => ast::Module::cast(node.clone())?.item_list().map(|_| "module"),
        _ => {
            let f = ast::Fn::cast(node.clone())?;
            let sort = match node.parent()?.kind() {
                K::EXTERN_ITEM_LIST => return None,
                K::ASSOC_ITEM_LIST if in_trait_impl(node) => return None,
                K::ASSOC_ITEM_LIST if node.parent()?.parent()?.kind() == K::TRAIT => return Some("trait method"),
                K::ASSOC_ITEM_LIST => "method",
                _ => "function",
            };
            let is_foreign =
                f.abi().is_some_and(|abi| abi.abi_string().is_none_or(|name| name.syntax().text().trim_matches('"') != "Rust"));
            (!(is_foreign && has_attr(node, is_no_mangle))).then_some(sort)
        }
    }
}

/// What rustc says of the pattern `node`, one name: a new variable or a constant.
fn pattern(node: &SyntaxNode, name: &str, own: &OwnMacros<'_>, outside: Option<&Place<'_>>) -> Option<(Lint, &'static str)> {
    let pat = ast::IdentPat::cast(node.clone())?;
    let is_new = pat.ref_token().is_some() || pat.mut_token().is_some() || pat.at_token().is_some();
    let reading = if is_new { Reading::New } else { reading(node, name, own, outside) };
    match reading {
        // `S { a }`: the field has the finding.
        Reading::New if is_snake_case(name) || is_shorthand(node) || !is_a_variable(node) => None,
        Reading::New => Some((Lint::NonSnakeCase, "variable")),
        Reading::Constant => (!is_upper_case(name)).then_some((Lint::NonUpperCaseGlobals, "constant in pattern")),
        Reading::Unknown => None,
    }
}

/// Is `node` the pattern of a field that it names?
fn is_shorthand(node: &SyntaxNode) -> bool {
    node.parent().and_then(ast::RecordPatField::cast).is_some_and(|field| field.name_ref().is_none())
}

/// Does rustc look at the pattern `node`? Not where it is a parameter in an `extern` block.
fn is_a_variable(node: &SyntaxNode) -> bool {
    let parameter = node.parent().filter(|p| p.kind() == SyntaxKind::PARAM).and_then(|p| p.parent()?.parent());
    !parameter.is_some_and(|f| f.kind() == SyntaxKind::FN && in_extern_block(&f))
}

/// What a name alone in a pattern is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// A new variable.
    New,
    /// A constant of the file's.
    Constant,
    /// A unit struct or a static, or perhaps a constant or a variant from elsewhere.
    Unknown,
}

/// What a scope gives to patterns.
#[derive(Default)]
struct Scope {
    constants: HashSet<String>,
    /// Unit structs, statics and what a `use` names.
    others: HashSet<String>,
    /// A `use` with a `*` or a macro's call may give any name.
    any: bool,
    /// `use super::*`: it has what the module around it has.
    outer: bool,
}

/// The scopes of a file that patterns were read in, by their node; the memo is the last file's, kept with its root so that no other can be taken for
/// it.
type Scopes = (SyntaxNode, HashMap<SyntaxNode, Rc<Scope>>);

/// What the name `name` alone in the pattern `node` is. A name that nothing in its module gives is new. Where a glob or a macro may give it, it is
/// taken for new where a constant wouldn't compile, as after `let`, and where it is written `likeThis`, but for `kLikeThis`, which is how
/// constants of C libraries are written.
fn reading(node: &SyntaxNode, name: &str, own: &OwnMacros<'_>, outside: Option<&Place<'_>>) -> Reading {
    // What is around the call of a macro isn't in what that writes.
    let mut any = own.is_within();
    // What is in a macro's arguments is in a tree of its own, and then where the call is.
    let calls = std::iter::successors(outside, |p| p.outside).map(|p| p.call);
    for tree in std::iter::once(node).chain(calls) {
        let mut is_whole = false;
        for around in counted(tree.ancestors()) {
            if !matches!(around.kind(), SyntaxKind::STMT_LIST | SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST) {
                continue;
            }
            let scope = scope_of(&around, own);
            if scope.constants.contains(name) {
                return Reading::Constant;
            }
            if scope.others.contains(name) {
                return Reading::Unknown;
            }
            any |= scope.any || (around.kind() == SyntaxKind::SOURCE_FILE && (scope.outer || !names().is_module));
            if around.kind() == SyntaxKind::ITEM_LIST && !scope.outer {
                is_whole = true;
                break;
            }
        }
        if is_whole {
            break;
        }
    }
    let is_like_a_variable = || {
        let name = name.trim_start_matches('_');
        name.starts_with(char::is_lowercase) && !name.strip_prefix('k').is_some_and(|rest| rest.starts_with(char::is_uppercase))
    };
    if name == "None" || (any && !is_like_a_variable() && !cannot_fail(node)) { Reading::Unknown } else { Reading::New }
}

/// Is the pattern `node` where one that can fail doesn't compile: in a `let` without an `else`, a parameter or a `for`?
fn cannot_fail(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let whole = counted(node.ancestors()).take_while(|n| ast::Pat::can_cast(n.kind()) || is_part_of_a_pattern(n.kind())).last();
    let Some(around) = whole.and_then(|whole| whole.parent()) else { return false };
    match around.kind() {
        K::FOR_EXPR | K::PARAM => true,
        K::LET_STMT => ast::LetStmt::cast(around).is_some_and(|l| l.let_else().is_none()),
        _ => false,
    }
}

fn is_part_of_a_pattern(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::RECORD_PAT_FIELD | SyntaxKind::RECORD_PAT_FIELD_LIST)
}

fn scope_of(node: &SyntaxNode, own: &OwnMacros<'_>) -> Rc<Scope> {
    thread_local! {
        static LAST: RefCell<Option<Scopes>> = const { RefCell::new(None) };
    }
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if last.as_ref().is_none_or(|(known, _)| *known != root) {
            *last = Some((root, HashMap::new()));
        }
        let Some((_, scopes)) = last.as_mut() else { return Rc::default() };
        scopes.entry(node.clone()).or_insert_with(|| Rc::new(read(node, own))).clone()
    })
}

fn read(node: &SyntaxNode, own: &OwnMacros<'_>) -> Scope {
    use SyntaxKind as K;
    let mut out = Scope::default();
    let name = |n: &SyntaxNode| Some(bare(ast::AnyHasName::cast(n.clone())?.name()?.text()).to_string());
    let is_item = |kind| {
        let is_call = matches!(kind, K::EXPR_STMT | K::MACRO_CALL | K::MACRO_EXPR);
        is_call || matches!(kind, K::CONST | K::EXTERN_BLOCK | K::STATIC | K::STRUCT | K::USE)
    };
    for child in counted(node.children()).filter(|n| is_item(n.kind())) {
        match child.kind() {
            K::CONST => out.constants.extend(name(&child)),
            K::STATIC | K::STRUCT => out.others.extend(name(&child)),
            K::USE => {
                for tree in counted(child.descendants()).filter_map(ast::UseTree::cast) {
                    if tree.star_token().is_some() {
                        let is_outer = node.kind() == K::ITEM_LIST && tree.syntax().text() == "super::*";
                        out.outer |= is_outer;
                        out.any |= !is_outer;
                    }
                    let given = match tree.rename() {
                        Some(to) => to.name().map(|n| bare(n.text()).to_string()),
                        None => tree.path().and_then(|p| Some(bare(p.segment()?.name_ref()?.text()).to_string())),
                    };
                    out.others.extend(given.filter(|_| tree.use_tree_list().is_none()));
                }
            }
            K::EXTERN_BLOCK => {
                let items = ast::ExternBlock::cast(child).and_then(|b| b.extern_item_list());
                out.others
                    .extend(items.iter().flat_map(|l| l.syntax().children()).filter(|n| n.kind() == K::STATIC).filter_map(|n| name(&n)));
            }
            // An item that a macro writes has the name that is written, in a function's body too: only a variable's is the macro's own.
            _ => out.any = out.any || may_write_an_item(&child, own),
        }
    }
    out
}

/// Is `node`, an item or a statement, the call of a macro that may write an item? Most of std's don't.
fn may_write_an_item(node: &SyntaxNode, own: &OwnMacros<'_>) -> bool {
    use SyntaxKind as K;
    let inside = |node: SyntaxNode, kind| {
        if node.kind() == kind { node.children().find(|n| !matches!(n.kind(), K::ATTR | K::DOC_COMMENT)) } else { Some(node) }
    };
    let call = inside(node.clone(), K::EXPR_STMT).and_then(|n| inside(n, K::MACRO_EXPR)).and_then(ast::MacroCall::cast);
    call.is_some_and(|call| !arguments::is_known_std(&call, own))
}

/// Does `node` have an attribute that `is` one, also in a `cfg_attr`, whatever its predicate?
fn has_attr(node: &SyntaxNode, is: fn(&str) -> bool) -> bool {
    fn any(attr: &str, is: fn(&str) -> bool) -> bool {
        is(attr) || cfg_attr(attr).is_some_and(|(_, inner)| inner.into_iter().any(|a| any(a, is)))
    }
    own_attrs(node).any(|a| any(&a, is))
}

fn is_repr_c(attr: &str) -> bool {
    attr.strip_prefix("repr(").and_then(|rest| rest.strip_suffix(')')).is_some_and(|list| crate::cfg::split(list).contains(&"C"))
}

fn is_no_mangle(attr: &str) -> bool {
    matches!(attr, "no_mangle" | "unsafe(no_mangle)")
}

/// Is `c` another letter at the start of a title? std's `to_titlecase` isn't stable: it is `to_uppercase` but for the letters that are two, as in `ǅ`
/// and `ᾈ`, and Georgian's, which has capitals and doesn't start a word with one.
fn changes_when_titlecased(c: char) -> bool {
    match c {
        '\0'..='\x7f' => c.is_ascii_lowercase(),
        'Ǆ' | 'Ǉ' | 'Ǌ' | 'Ǳ' => true,
        'ǅ' | 'ǈ' | 'ǋ' | 'ǲ' | '\u{10d0}'..='\u{10ff}' | '\u{1fbc}' | '\u{1fcc}' | '\u{1ffc}' => false,
        '\u{1f88}'..='\u{1faf}' if u32::from(c) & 8 != 0 => false,
        _ => !c.to_uppercase().eq([c]),
    }
}

/// Is `c` a letter that has a small form and one for the start of a title?
fn has_case(c: char) -> bool {
    if c.is_ascii() { c.is_ascii_alphabetic() } else { !c.to_lowercase().eq([c]) || changes_when_titlecased(c) }
}

/// Is `name`, without its `r#`, as rustc wants a type's?
fn is_upper_camel_case(name: &str) -> bool {
    let name = name.trim_matches('_');
    let Some(first) = name.chars().next() else { return true };
    let mut last = '\0';
    let is_odd = |c: char| match (std::mem::replace(&mut last, c), c) {
        ('_', '_') => true,
        ('_', _) if has_case(c) => true,
        (before, '_') if has_case(before) => true,
        _ => c.is_uppercase() && changes_when_titlecased(c),
    };
    !(changes_when_titlecased(first) || name.chars().any(is_odd))
}

/// Is `name`, without its `r#`, as rustc wants a variable's? A lifetime has its `'`.
pub(crate) fn is_snake_case(name: &str) -> bool {
    let name = name.trim_start_matches('\'').trim_matches('_');
    !name.contains("__") && name.chars().all(|c| if c.is_ascii() { !c.is_ascii_uppercase() } else { c.to_lowercase().eq([c]) })
}

/// Is `name`, without its `r#`, as rustc wants a constant's?
fn is_upper_case(name: &str) -> bool {
    name.chars().all(|c| if c.is_ascii() { !c.is_ascii_lowercase() } else { c.to_uppercase().eq([c]) })
}

/// What the lints of this file get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::NonCamelCaseTypes => {
            "a type that a macro writes or that is in another macro's arguments; a `repr(C)` in a `cfg_attr`, which counts whatever its predicate; an \
             associated type of an inherent `impl`, which is unstable; an item under a `cfg` that nagz can't tell to be off here, which is reported"
        }
        Lint::NonSnakeCase => {
            "a name that a macro writes or that is in another macro's arguments; the crate's own name; a name alone in a pattern that can fail and that a glob of another module than the one around it, \
             a macro or a `use` may give, which is left alone unless it is written `likeThis`; a unit struct of another module that `let` names by a glob, which \
             is taken for a variable; a name in capitals in a pattern of a file that an `include!` loads, which is left alone; a `no_mangle` in a `cfg_attr`, which counts whatever its predicate; an item under a `cfg` that nagz can't tell to be off here, which is reported"
        }
        _ => {
            "a constant that a macro writes or that is in another macro's arguments; a constant in a pattern that another module has or that is alone in the arguments of a macro; a `no_mangle` in a \
             `cfg_attr`, which counts whatever its predicate; an item under a `cfg` that nagz can't tell to be off here, which is reported"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use super::{is_snake_case, is_upper_camel_case, is_upper_case};
    use crate::Lint;

    // The answers in these tests are rustc 1.100.1's (2026-12-26).

    #[test]
    fn a_name_is_in_the_case_that_rustc_asks_for() {
        for good in ["A", "Ab", "X86_64", "_A_", "HTTPServer", "É", "ა", "ǅa", "_", "数"] {
            assert!(is_upper_camel_case(good), "{good}");
        }
        for bad in ["a", "Foo_1", "A_b", "A_B", "A__1", "A1_B", "é", "ß", "ǆ", "Ǆa"] {
            assert!(!is_upper_camel_case(bad), "{bad}");
        }
        for (name, is_snake) in
            [("a_b", true), ("'a", true), ("__a__", true), ("a__b", false), ("aB", false), ("É", false), ("ß", true), ("数", true)]
        {
            assert_eq!(is_snake_case(name), is_snake, "{name}");
        }
        for (name, is_upper) in [("A_B", true), ("A__1", true), ("_", true), ("Ab", false), ("é", false), ("ß", false)] {
            assert_eq!(is_upper_case(name), is_upper, "{name}");
        }
    }

    #[test]
    fn the_finding_is_at_the_name_and_says_what_it_is_of() {
        assert_eq!(
            found(Lint::NonCamelCaseTypes, "pub enum E { r#in }"),
            [(1, 14, "variant `in` should have an upper camel case name".to_string())]
        );
        assert_eq!(
            found(Lint::NonSnakeCase, "fn f<'A>(a: &'A u8) {}"),
            [(1, 6, "lifetime `'A` should have a snake case name".to_string())]
        );
        assert_eq!(
            found(Lint::NonUpperCaseGlobals, "fn f<const n: u8>() {}"),
            [(1, 12, "const parameter `n` should have an upper case name".to_string())]
        );
    }

    #[test]
    fn a_name_in_a_pattern_is_new_unless_something_may_give_it() {
        let of = |text: &str| places(Lint::NonSnakeCase, text);
        assert_eq!(of("fn f(a: u8) { match a { A => {} } }"), [(1, 25)]);
        for given in ["const A: u8 = 1;", "use m::A;", "use m::{B as A};", "use m::*;", "m! {}"] {
            assert_eq!(of(&format!("{given}\nfn f(a: u8) {{ match a {{ A => {{}} }} }}")), [], "{given}");
        }
        // After `let` a constant doesn't compile, and few are written like this.
        assert_eq!(of("use m::*;\nfn f(a: u8) { let A = a; match a { aB => {} } }"), [(2, 19), (2, 36)]);
        assert_eq!(of("use m::*;\nfn f(a: u8) { match a { kAb => {} _ => {} } }"), []);
        // What is around a module isn't in it, but for one that asks for it.
        assert_eq!(of("const A: u8 = 1;\nmod m { fn f(a: u8) { match a { A => {} } } }"), [(2, 33)]);
        assert_eq!(of("const A: u8 = 1;\nmod m { use super::*; fn f(a: u8) { match a { A | B => {} } } }"), [(2, 51)]);
    }

    #[test]
    fn a_macro_in_a_body_may_write_the_constant_that_a_pattern_names() {
        let of = |text: &str| places(Lint::NonSnakeCase, text);
        for call in ["k!();", "k! {}", "k!(A, 3);", "#[allow(unused)] k!();", "m::k!();", "thread_local! { static A: u8 = 1; }"] {
            assert_eq!(of(&format!("fn f(a: u8) {{ {call} match a {{ A => {{}} _ => {{}} }} }}")), [], "{call}");
            assert_eq!(of(&format!("fn f(a: u8) {{ match a {{ A => {{}} _ => {{}} }} {call} }}")), [], "{call}");
        }
        // An item of another block isn't in sight, std's macros write none, and a macro in an expression can't.
        for call in ["{ k!(); }", "println!();", "std::assert!(a == 1);", "let b = k!();", "k!().b();"] {
            assert_eq!(of(&format!("fn f(a: u8) {{ {call}\nmatch a {{ A => {{}} _ => {{}} }} }}")), [(2, 11)], "{call}");
        }
        assert_eq!(of("macro_rules! println { () => { const A: u8 = 1; } }\nfn f(a: u8) { println!(); match a { A => {} _ => {} } }"), []);
        assert_eq!(of("fn f(a: u8) { k!(); let A = a; match a { aB => {} } }"), [(1, 25), (1, 42)]);
    }

    #[test]
    fn a_file_that_an_include_loads_has_the_names_around_it() {
        let of = |lib: &str| {
            let included = "fn f(a: u8) {\n    match a { A => {}\n    aB => {} }\n}";
            crate::crate_lints::tests::found(&[("src/lib.rs", lib), ("src/t.rs", included)], Lint::NonSnakeCase)
        };
        assert_eq!(of("const A: u8 = 1; include!(\"t.rs\");"), ["src/t.rs:3"]);
        assert_eq!(of("mod t;"), ["src/t.rs:2", "src/t.rs:3"]);
    }

    #[test]
    fn a_constant_that_a_pattern_names_is_found_there_too() {
        let of = |text: &str| places(Lint::NonUpperCaseGlobals, text);
        assert_eq!(of("const a: u8 = 1;\nfn f(b: u8) { match b { a => {} c => {} } }"), [(1, 7), (2, 25)]);
        // `let` names a new variable.
        assert_eq!(of("fn f() { let a = 1; let mut b = 1; }"), []);
    }

    #[test]
    fn a_module_with_a_file_of_its_own_has_the_levels_of_that_file() {
        let of = |inside: &str| {
            let lib = "#![warn(non_snake_case)]\npub mod aB;";
            crate::crate_lints::tests::found(&[("src/lib.rs", lib), ("src/aB.rs", inside)], Lint::NonSnakeCase)
        };
        assert_eq!(of(""), ["src/lib.rs:2"]);
        assert_eq!(of("#![allow(non_snake_case)]"), [""; 0]);
    }
}
