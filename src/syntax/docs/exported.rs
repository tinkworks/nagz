//! `missing_errors_doc`, `too_long_first_doc_paragraph` and `unnecessary_safety_doc`, ported from clippy's `doc/too_long_first_doc_paragraph.rs`,
//! `doc/missing_headers.rs` and `doc/mod.rs` at its `rust-1.100.0` tag. All are about what a crate exports, so what an item may have is a
//! [`Candidate`]. The docs in the file of a module are for [`crate::module_files`].

use super::{Pieces, pieces};
use crate::Lint;
use crate::gated::{Asks, Candidate, Via, When, may_export_member};
use crate::safety_doc::{has_heading, has_safety_heading, markdown, names_safety};
use crate::source::{head_start, own_attrs};
use crate::syntax::attributes::list;
use crate::syntax::doc_markdown::may_be_rewritten;
use crate::syntax::options::facts::facts;
use crate::syntax::panics::result_fn::is_result;
use crate::syntax::scope;
use crate::work::metered;
use pulldown_cmark::{BrokenLink, CowStr, Event, Parser, Tag, TagEnd};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextSize};

/// The lints of this file: with `check-private-items`, they are about what the crate doesn't export too.
pub(crate) const LINTS: &[Lint] = &[Lint::MissingErrorsDoc, Lint::TooLongFirstDocParagraph, Lint::UnnecessarySafetyDoc];

/// The most characters that the first paragraph may have.
pub(crate) const LONGEST: usize = 200;

/// What the docs of `item` may have, and those of the functions in it. `may_have_sections` says whether some text of its file is a safety
/// section's: in most none is, and nothing is looked at for it. With `private`, what nothing can export has them too.
pub(crate) fn candidates(item: &SyntaxNode, may_have_sections: bool, private: bool, out: &mut Vec<Candidate>) {
    // What is in an `impl`, a trait or an `extern` block is that one's.
    if item.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST)) {
        return;
    }
    metered("exported_docs", || {
        if on_a_module_page(item.kind())
            && let Some(start) = too_long(item)
        {
            // A macro is exported by an attribute, and else by nothing.
            let is_macro = item.kind() == SyntaxKind::MACRO_RULES;
            let everywhere = is_macro && own_attrs(item).any(|a| a == "macro_export");
            let via = if is_macro { Via::Never } else { Via::Item };
            out.push(candidate(Lint::TooLongFirstDocParagraph, item, start, TOO_LONG, via, everywhere));
        }
        if may_have_sections {
            safe(item, out);
        }
    });
    metered("missing_errors_doc", || errors(item, private, out));
}

/// What `too_long_first_doc_paragraph` says.
pub(crate) const TOO_LONG: &str = "first doc comment paragraph is too long";

fn candidate(lint: Lint, node: &SyntaxNode, start: TextSize, message: &str, via: Via, spare: bool) -> Candidate {
    crate::work::found(lint);
    let (when, message) = (When::Always, message.to_string());
    Candidate {
        lint,
        node: node.clone(),
        start,
        message,
        when,
        via,
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: None,
        spare,
    }
}

/// The items that rustdoc lists on the page of their module.
fn on_a_module_page(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::CONST | K::ENUM | K::FN | K::MACRO_RULES | K::MODULE | K::STATIC | K::STRUCT | K::TRAIT | K::TYPE_ALIAS | K::UNION)
}

/// `unnecessary_safety_doc` on `item` and the functions in it.
fn safe(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    const FUNCTION: &str = "safe function's docs have unnecessary `# Safety` section";
    let lint = Lint::UnnecessarySafetyDoc;
    let mut function = |f: &SyntaxNode, via: Via| {
        if ast::Fn::cast(f.clone()).is_some_and(|f| f.unsafe_token().is_none())
            && has_a_section(f)
            && !own_attrs(f).any(|a| has_features(&a))
        {
            out.push(candidate(lint, f, head_start(f), FUNCTION, via, false));
        }
    };
    let methods = |list: Option<ast::AssocItemList>| {
        list.into_iter().flat_map(|l| l.syntax().children()).filter(|n| n.kind() == SyntaxKind::FN).collect::<Vec<_>>()
    };
    match item.kind() {
        SyntaxKind::FN => function(item, Via::Item),
        SyntaxKind::IMPL => {
            let Some(imp) = ast::Impl::cast(item.clone()).filter(|i| i.trait_().is_none()) else { return };
            for f in methods(imp.assoc_item_list()) {
                function(&f, Via::Method(crate::outline::type_path(imp.self_ty())));
            }
        }
        SyntaxKind::TRAIT => {
            let Some(of) = ast::Trait::cast(item.clone()) else { return };
            for f in methods(of.assoc_item_list()) {
                function(&f, Via::Item);
            }
            // Clippy asks nothing of who can name the trait.
            if of.unsafe_token().is_none() && has_a_section(item) {
                let message = "docs for safe trait have unnecessary `# Safety` section";
                out.push(candidate(lint, item, head_start(item), message, Via::Never, true));
            }
        }
        _ => {}
    }
}

/// Is `attr` a `#[target_feature(..)]`, which makes a safe function unsafe to clippy?
fn has_features(attr: &str) -> bool {
    attr.contains("target_feature(")
}

/// `missing_errors_doc` on `item` and the functions in it.
fn errors(item: &SyntaxNode, private: bool, out: &mut Vec<Candidate>) {
    let mut function = |f: &ast::Fn, via: Via| {
        let Some(path) = result_of(f).filter(|_| lacks_heading(f.syntax(), "Errors")) else { return };
        let (node, message) = (f.syntax(), "docs for function returning `Result` missing `# Errors` section");
        // What is reported by the file alone has no crate to ask.
        let is_std = || f.ret_type().and_then(|r| r.ty()).is_some_and(|ty| is_result(ty, &facts(node, None)));
        if !private || is_std() {
            let mut found = candidate(Lint::MissingErrorsDoc, node, head_start(node), message, via, false);
            found.asks = Some(Box::new(Asks::Result(path)));
            out.push(found);
        }
    };
    let functions = |list: Option<ast::AssocItemList>| {
        list.into_iter().flat_map(|l| crate::work::counted(l.syntax().children())).filter_map(ast::Fn::cast)
    };
    match item.kind() {
        SyntaxKind::FN if private || may_export_member(item) => {
            let Some(f) = ast::Fn::cast(item.clone()) else { return };
            function(&f, Via::Item);
        }
        SyntaxKind::IMPL => {
            let Some(imp) = ast::Impl::cast(item.clone()).filter(|i| i.trait_().is_none()) else { return };
            for f in functions(imp.assoc_item_list()).filter(|f| private || may_export_member(f.syntax())) {
                function(&f, Via::Method(crate::outline::type_path(imp.self_ty())));
            }
        }
        SyntaxKind::TRAIT if private || may_export_member(item) => {
            let Some(of) = ast::Trait::cast(item.clone()) else { return };
            // To clippy an `async fn` of a trait returns an `impl Future`, with a body or without.
            functions(of.assoc_item_list()).filter(|f| f.async_token().is_none()).for_each(|f| function(&f, Via::Item));
        }
        _ => {}
    }
}

/// The path of the type that `f` returns, or that the future of an `async` one gives, when its name is or ends with `Result`: an alias may have one such as `ParseResult`.
fn result_of(f: &ast::Fn) -> Option<Vec<String>> {
    // Most return something else: the green tree says so without a node made.
    let green = f.syntax().green();
    let returned = green.children().filter_map(NodeOrToken::into_node).find(|n| SyntaxKind::from(n.kind().0) == SyntaxKind::RET_TYPE)?;
    let mut stack = vec![returned.children()];
    let mut named = false;
    while let Some(children) = stack.last_mut() {
        match children.next() {
            Some(NodeOrToken::Node(n)) => stack.push(n.children()),
            Some(NodeOrToken::Token(t)) => named |= t.text().ends_with("Result"),
            None => _ = stack.pop(),
        }
    }
    if !named {
        return None;
    }
    let path = crate::outline::type_path(f.ret_type()?.ty());
    if path.last().is_none_or(|name| !name.ends_with("Result")) {
        return None;
    }
    // `Self::Result` and `T::Result` are types that a trait names, and a parameter may have the name itself.
    let is_a_parameter = || f.syntax().ancestors().any(|around| scope::declares_parameter(&around, &path[0]));
    (path[0] != "Self" && !is_a_parameter()).then_some(path)
}

/// Do the docs of `node` surely have no section with the heading `name`? Those that can't be read may have it.
pub(super) fn lacks_heading(node: &SyntaxNode, name: &str) -> bool {
    readable(node).is_some_and(|docs| !has_heading(&markdown(docs.texts), name))
}

/// The docs of `node` as their list has them, unless nothing is to be said of them: those that can't be read or that a macro may change.
fn docs(node: &SyntaxNode) -> Option<Pieces> {
    readable(node).filter(|found| !found.texts.is_empty())
}

/// [`docs`], of what has none too.
fn readable(node: &SyntaxNode) -> Option<Pieces> {
    let list = list::of(node, &crate::builds::Features::default());
    if list.docs_unknown || list.removed {
        return None;
    }
    let found = pieces(&list);
    let none = found.hidden || found.suspicious.is_some();
    (!none && !node.ancestors().any(|n| may_be_rewritten(&n, false))).then_some(found)
}

/// Do the docs of `node` have a `# Safety`?
fn has_a_section(node: &SyntaxNode) -> bool {
    // Nearly none has the word: the green tree says so without a node made.
    let mut said = false;
    in_docs(node, |text| said |= names_safety(text));
    said && docs(node).is_some_and(|docs| has_safety_heading(&markdown(docs.texts)))
}

/// Give `see` the text of each token of the docs and attributes of `node`, those inside it too. It reads the green tree, which
/// allocates nearly nothing: every item is asked.
fn in_docs(node: &SyntaxNode, mut see: impl FnMut(&str)) {
    use SyntaxKind as K;
    let green = node.green();
    // The children to look among, and whether they begin a body.
    let mut lists = vec![(green.children(), false)];
    while let Some((children, is_body)) = lists.pop() {
        // Before the item's own first word.
        let mut leading = true;
        for child in children {
            match child {
                NodeOrToken::Node(n) => match SyntaxKind::from(n.kind().0) {
                    K::ATTR | K::DOC_COMMENT if leading => {
                        let mut stack = vec![n.children()];
                        while let Some(inside) = stack.last_mut() {
                            match inside.next() {
                                Some(NodeOrToken::Node(n)) => stack.push(n.children()),
                                Some(NodeOrToken::Token(t)) => see(t.text()),
                                None => _ = stack.pop(),
                            }
                        }
                    }
                    K::ASSOC_ITEM_LIST | K::BLOCK_EXPR | K::ITEM_LIST | K::STMT_LIST if leading || !is_body => {
                        leading = false;
                        lists.push((n.children(), true));
                    }
                    _ => leading = false,
                },
                NodeOrToken::Token(t) => leading &= SyntaxKind::from(t.kind().0).is_trivia() || (is_body && t.text() == "{"),
            }
            if is_body && !leading {
                break;
            }
        }
    }
}

/// Whether the first paragraph of `node`'s docs may be too long, by the lengths of its comments: up to an empty one, where the text begins
/// as a paragraph does.
fn may_be_too_long(node: &SyntaxNode) -> bool {
    let (mut length, mut ended, mut plain) = (0, false, None);
    in_docs(node, |text| {
        let line = text.strip_prefix("///").or_else(|| text.strip_prefix("//!"));
        let said = line.unwrap_or(text).trim();
        // Not a list, a quote, a table or a code block, which may go on after an empty line.
        let is_plain =
            || line.is_some() && !said.starts_with("```") && said.starts_with(|c: char| c.is_alphabetic() || c == '`' || c == '[');
        if said.is_empty() {
            ended |= plain == Some(true);
        } else if !ended {
            plain = plain.or_else(|| Some(is_plain()));
            length += text.len();
        }
    });
    length > LONGEST
}

/// Where the docs of `node` start, if their first paragraph is too long and in more than one comment.
pub(crate) fn too_long(node: &SyntaxNode) -> Option<TextSize> {
    if !may_be_too_long(node) {
        return None;
    }
    let docs = docs(node)?;
    let start = docs.first?;
    // One comment that has the whole of it has nothing that an empty line could go after.
    let first = docs.texts.first()?.1.trim().chars().count();
    let more = docs.texts.len() > 1;
    let (shown, written) = first_paragraph(&markdown(docs.texts));
    (more && shown > LONGEST && first < written).then_some(start)
}

/// How many characters rustdoc shows of the first paragraph of `doc`, and how many it is written with.
fn first_paragraph(doc: &str) -> (usize, usize) {
    let mut fake = |_: BrokenLink<'_>| Some((CowStr::from("fake"), CowStr::from("fake")));
    let (mut length, mut written) = (0, 0);
    for (event, range) in Parser::new_with_broken_link_callback(doc, super::doctests::OPTIONS, Some(&mut fake)).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { .. } | Tag::Paragraph | Tag::Item) => written = doc[range].chars().count(),
            Event::End(TagEnd::Heading(_) | TagEnd::Paragraph | TagEnd::Item) => break,
            Event::SoftBreak | Event::HardBreak => length += 1,
            Event::Code(text) | Event::Text(text) => length += text.chars().count(),
            _ => {}
        }
    }
    (length, written)
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found;
    use crate::syntax::tests::places;

    /// The docs of two lines, whose paragraph is as long as `length` says.
    fn docs(length: usize) -> String {
        format!("/// {}\n/// b\n", "a".repeat(length - 2))
    }

    #[test]
    fn a_first_paragraph_may_have_two_hundred_characters() {
        let count = |text: &str| places(Lint::TooLongFirstDocParagraph, text).len();
        assert_eq!((count(&format!("{}pub fn f() {{}}", docs(200))), count(&format!("{}pub fn f() {{}}", docs(201)))), (0, 1));
        // One comment has nothing after it that an empty line could go before; one after another paragraph is not the first.
        assert_eq!(count(&format!("/// {}\npub fn f() {{}}", "a".repeat(300))), 0);
        assert_eq!(count(&format!("/// {}\n/// \n/// b\npub fn f() {{}}", "a".repeat(300))), 1);
        assert_eq!(count(&format!("/// a\n///\n{}pub fn f() {{}}", docs(300))), 0);
    }

    #[test]
    fn only_what_the_crate_exports_and_its_module_lists_has_a_paragraph_too_long() {
        let long = docs(300);
        let lines = |text: &str| places(Lint::TooLongFirstDocParagraph, text).into_iter().map(|(line, _)| line).collect::<Vec<_>>();
        assert_eq!(lines(&format!("{long}fn f() {{}}\n{long}pub(crate) struct S;\n{long}pub struct T;")), [7]);
        assert_eq!(lines(&format!("pub struct S;\n{long}impl S {{\n{long}pub fn f() {{}}\n}}")), [0; 0]);
        assert_eq!(lines(&format!("mod m {{\n{long}pub fn f() {{}}\n{long}pub fn g() {{}}\n}}\npub use m::g;")), [5]);
        assert_eq!(lines(&format!("{long}#[macro_export]\nmacro_rules! a {{ () => {{}} }}\n{long}macro_rules! b {{ () => {{}} }}")), [1]);
    }

    #[test]
    fn the_docs_in_a_module_s_file_are_the_module_s() {
        let long = docs(300).replace("///", "//!");
        let warn = "#![warn(clippy::too_long_first_doc_paragraph)] ";
        let of = |lib: &str| found(&[("src/lib.rs", &format!("{warn}{lib}")), ("src/a.rs", &long)], Lint::TooLongFirstDocParagraph);
        assert_eq!(of("pub mod a;"), ["src/a.rs:1"]);
        for lib in
            ["mod a;", "#[doc(hidden)]\npub mod a;", "#[allow(clippy::too_long_first_doc_paragraph)]\npub mod a;", "/// b\npub mod a;"]
        {
            assert_eq!(of(lib), [""; 0], "{lib}");
        }
        assert_eq!(found(&[("src/lib.rs", &format!("{long}{warn}"))], Lint::TooLongFirstDocParagraph), [""; 0]);
    }

    #[test]
    fn a_safe_function_needs_no_safety_section() {
        let section = "/// # Safety\n";
        let lines = |text: &str| places(Lint::UnnecessarySafetyDoc, text).into_iter().map(|(line, _)| line).collect::<Vec<_>>();
        assert_eq!(lines(&format!("{section}pub fn f() {{}}\n{section}fn g() {{}}\n{section}pub unsafe fn h() {{}}")), [2]);
        assert_eq!(lines(&format!("pub struct S;\nimpl S {{\n{section}pub fn f() {{}}\n{section}fn g() {{}}\n}}")), [4]);
        // A trait's own wherever it is, those of its methods where it is exported.
        assert_eq!(lines(&format!("{section}trait T {{\n{section}fn f();\n}}\n{section}pub trait U {{\n{section}fn f();\n}}")), [2, 7, 9]);
        assert_eq!(lines(&format!("#[doc(hidden)]\npub mod m {{\n{section}pub fn f() {{}}\n}}")), [0; 0]);
        assert_eq!(lines(&format!("{section}#[target_feature(enable = \"neon\")]\npub fn f() {{}}")), [0; 0]);
        assert_eq!(lines("/// Safety\npub fn f() {}"), [0; 0]);
    }

    #[test]
    fn a_parameter_named_result_is_no_result() {
        let lines = |text: &str| places(Lint::MissingErrorsDoc, text).into_iter().map(|(line, _)| line).collect::<Vec<_>>();
        assert_eq!(lines("pub fn f<Result>(r: Result) -> Result { r }\npub fn g() -> Result<(), ()> { Ok(()) }"), [2]);
        assert_eq!(lines("pub struct S<Result>(Result);\nimpl<Result> S<Result> {\npub fn f(self) -> Result { self.0 }\n}"), [0; 0]);
        assert_eq!(lines("pub trait T<MyResult> {\nfn f() -> MyResult;\nfn g() -> Result<MyResult, ()>;\n}"), [3]);
        assert_eq!(lines("pub fn f<T: Tr>() -> T::Result { todo!() }\npub trait Tr { type Result; }"), [0; 0]);
    }

    #[test]
    fn the_main_of_a_program_is_a_function_like_any_other_in_its_test_build() {
        // As real clippy 1.100.1 has it with `--all-targets`.
        let main = "#![warn(clippy::missing_errors_doc)]\npub fn main() -> Result<(), ()> { Ok(()) }\n";
        let of = |path: &str, more: &str| {
            let manifest = format!("[package]\nname = \"a\"\nedition = \"2024\"\n{more}");
            found(&[("Cargo.toml", &manifest), (path, main)], Lint::MissingErrorsDoc)
        };
        assert_eq!(of("src/main.rs", ""), ["src/main.rs:2"]);
        assert_eq!(of("tests/t.rs", ""), ["tests/t.rs:2"]);
        let bin = "[[bin]]\nname = \"a\"\npath = \"src/main.rs\"\n";
        for no_harness in ["test = false\nbench = false\n", "harness = false\n"] {
            assert_eq!(of("src/main.rs", &format!("{bin}{no_harness}")), [""; 0], "{no_harness}");
        }
        for (kind, path) in [("test", "tests/t.rs"), ("bench", "benches/t.rs")] {
            assert_eq!(of(path, &format!("[[{kind}]]\nname = \"t\"\nharness = false\n")), [""; 0], "{kind}");
        }
        assert_eq!(of("examples/e.rs", ""), [""; 0]);
        assert_eq!(of("examples/e.rs", "[[example]]\nname = \"e\"\ntest = true\n"), ["examples/e.rs:2"]);
    }

    #[test]
    fn check_private_items_is_for_what_the_crate_keeps_too() {
        let section = "/// # Safety\n";
        let text = format!("{section}fn f() {{\n{section}fn g() {{}}\n}}\n{}struct S;\nimpl S {{\n{section}fn h() {{}}\n}}", docs(300));
        let mut config = crate::Config::default();
        config.apply_clippy_toml("check-private-items = true\n").expect("a valid file");
        let places = |lint| crate::syntax::tests::places_with(lint, &text, config.clone());
        assert_eq!(places(Lint::UnnecessarySafetyDoc), [(2, 1), (4, 1), (11, 1)]);
        assert_eq!(places(Lint::TooLongFirstDocParagraph), [(6, 1)]);
    }
}
