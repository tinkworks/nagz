//! `missing_panics_doc`: a function that the crate exports and that may panic, whose docs have no `# Panics`.
//!
//! Ported from clippy's `doc/missing_headers.rs` (rust-clippy at `rust-1.100.0`), which asks for the type of what an `unwrap` is called on. That is read here
//! as [`crate::syntax::panics`] reads it. A body is walked only where something turns the lint on ([`crate::exported_items`]).

use super::super::arguments::OwnMacros;
use super::super::constructs::is_checked;
use super::super::idioms::peel_parens;
use super::super::panics::{expects, unwraps::is_unwrap};
use super::super::scan::any_ident;
use super::exported::lacks_heading;
use crate::gated::{Candidate, Via, When, may_export_member};
use crate::source::{head_start, is_std_path, own_attrs};
use crate::syntax::is_rewritten;
use crate::syntax::options::ty::{Cx, Ty};
use crate::tokens::{Names, const_context, documented_panics, panics};
use crate::work::{counted, metered};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, WalkEvent};

/// What this gets wrong, for [`Lint::gap`].
pub(crate) const GAP: &str = "a function that a macro writes, or whose docs an attribute macro may give or change; an `unwrap` in the arguments of a macro that isn't std's, unless the \
     macro takes them as an expression, and one that a macro of the file makes of what it is given; an `unwrap` of something whose type isn't written is taken for an `Option`'s or a \
     `Result`'s unless the file has a function of that name, and an `expect` of it where its argument is a message: one of a type of another file or crate is reported; a macro that \
     another file of the package defines with the name of std's `panic!` or of an assertion, which is taken for std's; an `allow` in the arguments of a macro; what is in a `cfg_select!` or a `cfg_if!`; a `pub` item in a file \
     that no `mod` reaches has no finding";

/// `missing_panics_doc` on `item` and the functions in it. With `private`, what nothing can export has it too.
pub(crate) fn candidates(item: &SyntaxNode, private: bool, config: &Config, own: &OwnMacros<'_>, out: &mut Vec<Candidate>) {
    metered("missing_panics_doc", || match item.kind() {
        SyntaxKind::FN => {
            // What is in an `impl` is that one's, and nobody documents what is in a trait for its panics.
            let is_a_member = item.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST));
            if !is_a_member {
                out.extend(candidate(item, Via::Item, private, config, own));
            }
        }
        SyntaxKind::IMPL => {
            let Some(imp) = ast::Impl::cast(item.clone()).filter(|i| i.trait_().is_none()) else { return };
            let members = imp.assoc_item_list().into_iter().flat_map(|l| counted(l.syntax().children()));
            for f in members.filter(|n| n.kind() == SyntaxKind::FN) {
                out.extend(candidate(&f, Via::Method(crate::outline::type_path(imp.self_ty())), private, config, own));
            }
        }
        _ => {}
    });
}

fn candidate(node: &SyntaxNode, via: Via, private: bool, config: &Config, own: &OwnMacros<'_>) -> Option<Candidate> {
    if !private && !may_export_member(node) {
        return None;
    }
    let body = ast::Fn::cast(node.clone())?.body()?;
    // Most bodies have none of the names, and those aren't walked.
    let has_a_name = any_ident(body.syntax(), |name| matches!(name, "expect" | "unwrap") || panics(name).is_some());
    if !has_a_name || is_rewritten(node) || !lacks_heading(node, "Panics") || !may_panic(body.syntax(), config, own) {
        return None;
    }
    crate::work::found(Lint::MissingPanicsDoc);
    Some(Candidate {
        lint: Lint::MissingPanicsDoc,
        node: node.clone(),
        start: head_start(node),
        message: "docs for function which may panic missing `# Panics` section".to_string(),
        when: When::Always,
        via,
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: None,
        spare: false,
    })
}

/// Is there a `panic!`, an assertion, or an `unwrap` or `expect` of one of std's two types in `body`, its closures and `async` blocks too, that isn't in a
/// constant or an item of its own and that nothing there allows?
fn may_panic(body: &SyntaxNode, config: &Config, own: &OwnMacros<'_>) -> bool {
    let names = Names::new(own.year);
    let mut walk = body.preorder();
    while let Some(event) = walk.next() {
        let WalkEvent::Enter(node) = event else { continue };
        crate::work::step(1);
        let is_an_item = ast::Item::can_cast(node.kind()) && node.kind() != SyntaxKind::MACRO_CALL;
        if is_an_item || const_context(&node) == Some(true) {
            walk.skip_subtree();
            continue;
        }
        let found = if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
            is_unwrap(&call) || is_expect(&call)
        } else if let Some(call) = ast::MacroCall::cast(node.clone()) {
            is_a_panic(&call, own)
                || !picks_an_arm(&call) && {
                    let has_own = Cx::new(&node, None).facts.defs.contains_key("unwrap");
                    documented_panics(&call, &names, |name, at| match name {
                        "unwrap" => has_own,
                        "expect" => false,
                        _ => own.defines_at(name, at),
                    })
                }
        } else {
            false
        };
        if found && is_checked(&node, config, None) && !is_allowed(&node, body) {
            return true;
        }
    }
    false
}

/// Does `call` keep some of its arguments for one platform alone, and drop the others, as `cfg_select!` does?
fn picks_an_arm(call: &ast::MacroCall) -> bool {
    let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
    name.is_some_and(|n| matches!(n.text(), "cfg_if" | "cfg_select"))
}

/// Is `call` one of the macros of std's that the docs have to say something of? A `debug_assert!`, a `todo!` and an `unreachable!` are none.
fn is_a_panic(call: &ast::MacroCall, own: &OwnMacros<'_>) -> bool {
    let Some(path) = call.path() else { return false };
    let is_named = path.segment().and_then(|s| s.name_ref()).is_some_and(|n| panics(n.text()).is_some());
    is_named && is_std_path(&path) && !own.defines(call)
}

/// Is `call` an `expect` of an `Option` or a `Result`? Clippy leaves alone what a macro gives, as the receiver or the message.
fn is_expect(call: &ast::MethodCallExpr) -> bool {
    if call.name_ref().is_none_or(|n| n.text() != "expect") {
        return false;
    }
    let is_made = |e: ast::Expr| matches!(peel_parens(e), Some(ast::Expr::MacroExpr(_)) | None);
    let message = call.arg_list().and_then(|l| l.args().next());
    let Some(receiver) = call.receiver() else { return false };
    if is_made(receiver.clone()) || message.is_none_or(is_made) {
        return false;
    }
    // Of a `Result` whose error can't be, too: that is only for the lints on the `expect` itself.
    expects(call, None) || matches!(Cx::new(call.syntax(), None).expr(&receiver).peeled(), Ty::Sure(_))
}

/// Does an attribute between `node` and the end of `body` keep the lint quiet there? The nearest that names it counts.
fn is_allowed(node: &SyntaxNode, body: &SyntaxNode) -> bool {
    let inside = node.ancestors().take_while(|n| n != body).chain([body.clone()]);
    inside.flat_map(|n| own_attrs(&n).collect::<Vec<_>>().into_iter().rev()).find_map(|a| quiets(&a)).unwrap_or(false)
}

/// Does `attribute` keep the lint quiet? `None` when it doesn't name it. One under a `cfg_attr` is taken to.
fn quiets(attribute: &str) -> Option<bool> {
    let names_it = attribute
        .split(|c: char| c != ':' && c != '_' && !c.is_ascii_alphanumeric())
        .any(|word| matches!(word, "clippy::missing_panics_doc" | "clippy::pedantic"));
    let is_louder = ["warn(", "deny(", "forbid("].iter().any(|level| attribute.starts_with(level));
    names_it.then_some(!is_louder)
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found;
    use crate::syntax::tests::places_with;

    // The answers in these tests are clippy 1.100.1's (2027-01-01).

    /// The lines of `text` with a finding, after a first line that turns the lint on.
    fn lines(text: &str) -> Vec<u32> {
        let lib = format!("#![warn(clippy::missing_panics_doc)]\n{text}");
        let all = found(&[("src/lib.rs", &lib)], Lint::MissingPanicsDoc);
        all.iter().map(|at| at.rsplit(':').next().and_then(|line| line.parse::<u32>().ok()).expect("a line") - 1).collect()
    }

    #[test]
    fn what_may_panic_is_found() {
        for (body, is_found) in [
            ("o.unwrap();", true),
            ("o.expect(\"a\");", true),
            ("o.expect(&format!(\"a\"));", true),
            ("o.expect(concat!(\"a\", \"b\"));", false),
            ("r.unwrap_err(); o.unwrap_or(1);", false),
            ("Option::unwrap(o);", false),
            ("panic!();", true),
            ("std::panic!(\"a\");", true),
            ("assert!(a); ", true),
            ("assert_eq!(a, b);", true),
            ("assert_ne!(a, b);", true),
            ("debug_assert!(a); debug_assert_eq!(a, b); debug_assert_ne!(a, b);", false),
            ("unreachable!(); todo!(); unimplemented!();", false),
            ("debug_assert!(o.unwrap() == 1);", true),
            ("println!(\"{}\", o.unwrap());", true),
            ("println!(\"{}\", o.expect(\"a\"));", true),
            ("vec![panic!()];", false),
            ("vec![Some(panic!())];", true),
            ("cfg_select! { windows => { o.unwrap(); } _ => {} }", false),
            ("|| o.unwrap();", true),
            ("async { o.unwrap() };", true),
            ("fn g(o: Option<u8>) { o.unwrap(); }", false),
            ("const A: u8 = Some(1).unwrap(); [0; Some(1).unwrap()]; const { assert!(a) };", false),
        ] {
            let text = format!("pub fn f(o: Option<u8>, r: Result<u8, u8>) {{ {body} }}");
            assert_eq!(!lines(&text).is_empty(), is_found, "{body}");
        }
    }

    #[test]
    fn what_is_allowed_inside_counts_for_nothing() {
        let allow = "#[allow(clippy::missing_panics_doc)]";
        for (body, is_found) in [
            (format!("{allow} o.unwrap();"), false),
            (format!("{allow} let a = o.unwrap();"), false),
            (format!("{allow} {{ o.unwrap(); }}"), false),
            ("#[expect(clippy::missing_panics_doc)] o.unwrap();".to_string(), false),
            ("#[allow(clippy::pedantic)] o.unwrap();".to_string(), false),
            ("#[allow(clippy::all)] o.unwrap();".to_string(), true),
            (format!("{allow} {{ #[warn(clippy::missing_panics_doc)] o.unwrap(); }}"), true),
            (format!("match a {{ {allow} _ => assert!(b) }}"), false),
            (format!("{allow} o.unwrap(); o.unwrap();"), true),
            ("#![allow(clippy::missing_panics_doc)] o.unwrap();".to_string(), false),
        ] {
            assert_eq!(!lines(&format!("pub fn f(o: Option<u8>) {{ {body} }}")).is_empty(), is_found, "{body}");
        }
    }

    #[test]
    fn only_what_is_exported_and_has_no_section_is_found() {
        let f = "pub fn f() { panic!() }";
        assert_eq!(lines(&format!("{f}\nfn g() {{ panic!() }}\nmod m {{\n{f}\n}}\npub mod n {{\n{f}\n}}")), [1, 7]);
        for (docs, count) in [("# Panics", 0), ("## Panics", 0), ("# panics", 1), ("Panics", 1), ("# Errors", 1)] {
            assert_eq!(lines(&format!("/// {docs}\n{f}")).len(), count, "{docs}");
        }
        assert_eq!(lines(&format!("#[doc(hidden)]\n{f}\n#[doc(hidden)]\npub mod m {{\n{f}\n}}")), [0; 0]);
        // Those of an `impl` of the type itself, and none that a trait has or asks for.
        let of_s = "pub struct S;\nimpl S {\npub fn f() { panic!() }\nfn g() { panic!() }\n}";
        let of_t = "pub trait T {\nfn f() { panic!() }\n}\nimpl T for S {\nfn f() { panic!() }\n}";
        assert_eq!(lines(&format!("{of_s}\n{of_t}")), [3]);
    }

    #[test]
    fn a_macro_of_the_file_s_own_is_none_of_std_s() {
        let own = "macro_rules! assert { ($a:expr) => {} }\n";
        assert_eq!(lines(&format!("{own}pub fn f() {{ assert!(a); }}\npub fn g() {{ panic!(); }}")), [3]);
        assert_eq!(lines("struct P;\nimpl P { fn unwrap(self) {} }\npub fn f() { a().unwrap(); }"), [0; 0]);
    }

    #[test]
    fn check_private_items_is_for_what_the_crate_keeps_too() {
        let mut config = crate::Config::default();
        config.apply_clippy_toml("check-private-items = true\n").expect("a valid file");
        let text = "fn f() {\npub fn g() { panic!() }\n}\nstruct S;\nimpl S {\nfn h() { panic!() }\n}";
        assert_eq!(places_with(Lint::MissingPanicsDoc, text, config), [(2, 1), (6, 1)]);
    }
}
