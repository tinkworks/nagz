//! Items in which no lint of the index can fire, whatever their types are: a check answers these from the text of now, though an
//! edit reached them (tinkworks/nagz#9, step 4).
//!
//! Each lint fires at something written. `unwrap_used` and `clone_on_copy` need the method's name, `needless_borrow` a `&` or a
//! `ref`, `large_enum_variant` two variants and a field, `unused_must_use` a statement whose value is dropped. A macro can write
//! any of them, so only std's are let through that don't, and only where no other macro has the name: [`silent`] says which names
//! that is about, and [`taken`] which of them others have.

use std::collections::BTreeSet;

use ra_ap_syntax::ast;
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, SyntaxToken, T, TextRange};

use super::outline::{Kind, Outline, tokens};

/// std's macros whose value is `()` or `!`: as a statement they drop nothing.
const NOTHING: [&str; 14] = [
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "panic",
    "print",
    "println",
    "todo",
    "unimplemented",
    "unreachable",
];

/// Those with a value, which a statement would drop.
const VALUE: [&str; 11] =
    ["cfg", "concat", "env", "format", "format_args", "include_str", "matches", "stringify", "vec", "write", "writeln"];

/// The attributes of the language. No macro can have one's name: rustc calls that ambiguous. `test` and `derive` aren't among them.
const ATTRIBUTES: [&str; 28] = [
    "allow",
    "automatically_derived",
    "cfg",
    "cold",
    "deny",
    "deprecated",
    "doc",
    "expect",
    "export_name",
    "forbid",
    "ignore",
    "inline",
    "link",
    "link_name",
    "link_section",
    "macro_export",
    "macro_use",
    "must_use",
    "no_mangle",
    "non_exhaustive",
    "path",
    "proc_macro",
    "repr",
    "should_panic",
    "target_feature",
    "track_caller",
    "used",
    "warn",
];

/// Whether nothing can fire in an item but for its `functions`, which are items of their own. If so, the names of the macros and
/// attributes in it that must be std's, or a derive's.
pub fn silent(node: &SyntaxNode, functions: &[TextRange]) -> Option<Vec<String>> {
    let mut names = BTreeSet::new();
    // An attribute on what is around it can write it anew.
    for around in node.ancestors().skip(1) {
        around.children().filter_map(ast::Attr::cast).try_for_each(|a| attribute(&a, &mut names))?;
    }
    let own = |range: TextRange| !functions.iter().any(|f| f.contains_range(range));
    let import = matches!(node.kind(), SyntaxKind::USE | SyntaxKind::USE_TREE | SyntaxKind::EXTERN_CRATE);
    for node in node.descendants().filter(|n| own(n.text_range())) {
        // `use a::b as assert;` in a body gives a macro std's name there, and [`taken`] has only the imports among the items.
        if node.kind() == SyntaxKind::RENAME && !import {
            return None;
        }
        look(&node, &mut names)?;
    }
    for token in tokens(node).filter(|t| own(t.text_range())) {
        let word = token.text().trim_start_matches("r#");
        if matches!(word, "unwrap" | "unwrap_err" | "clone") || token.kind() == T![ref] {
            return None;
        }
    }
    Some(names.into_iter().collect())
}

fn look(node: &SyntaxNode, names: &mut BTreeSet<String>) -> Option<()> {
    let kind = node.kind();
    match kind {
        SyntaxKind::REF_EXPR | SyntaxKind::MACRO_RULES | SyntaxKind::MACRO_DEF | SyntaxKind::ERROR => return None,
        SyntaxKind::ATTR => {
            // No macro can be on a field, a variant, a parameter or an arm.
            let on = node.parent()?;
            let inert = matches!(
                on.kind(),
                SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD | SyntaxKind::VARIANT | SyntaxKind::PARAM | SyntaxKind::MATCH_ARM
            );
            if !inert {
                attribute(&ast::Attr::cast(node.clone())?, names)?;
            }
        }
        SyntaxKind::MACRO_CALL => call(&ast::MacroCall::cast(node.clone())?, names)?,
        SyntaxKind::ENUM => {
            let variants: Vec<_> = ast::Enum::cast(node.clone())?.variant_list()?.variants().collect();
            if variants.len() > 1 && variants.iter().any(|v| v.field_list().is_some()) {
                return None;
            }
        }
        SyntaxKind::EXPR_STMT => {
            let statement = ast::ExprStmt::cast(node.clone())?;
            let drops = statement.semicolon_token().is_some() && !gives_nothing(&statement.expr()?);
            if drops {
                return None;
            }
        }
        _ => {}
    }
    Some(())
}

/// Whether an expression has no value that must be used, by its form alone.
fn gives_nothing(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::BinExpr(e) => matches!(e.op_kind(), Some(ast::BinaryOp::Assignment { .. })),
        ast::Expr::MacroExpr(e) => {
            e.macro_call().and_then(|c| c.path()).is_some_and(|p| NOTHING.contains(&&*p.syntax().text().to_string()))
        }
        ast::Expr::ReturnExpr(_) | ast::Expr::BreakExpr(_) | ast::Expr::ContinueExpr(_) => true,
        ast::Expr::WhileExpr(_) | ast::Expr::ForExpr(_) => true,
        _ => false,
    }
}

fn attribute(attribute: &ast::Attr, names: &mut BTreeSet<String>) -> Option<()> {
    meta(&attribute.meta()?, names)
}

fn meta(of: &ast::Meta, names: &mut BTreeSet<String>) -> Option<()> {
    let path = match of {
        ast::Meta::CfgAttrMeta(m) => return m.metas().try_for_each(|m| meta(&m, names)),
        ast::Meta::CfgMeta(_) => return Some(()),
        ast::Meta::UnsafeMeta(m) => return meta(&m.meta()?, names),
        ast::Meta::KeyValueMeta(m) => m.path(),
        ast::Meta::TokenTreeMeta(m) => m.path(),
        ast::Meta::PathMeta(m) => m.path(),
    }?;
    let path = path.syntax().text().to_string();
    if ATTRIBUTES.contains(&&*path) || ["rustfmt::", "clippy::", "diagnostic::"].iter().any(|tool| path.starts_with(tool)) {
        return Some(());
    }
    // `#[serde(..)]` is a derive's, if no macro has that name.
    (!path.contains("::")).then(|| _ = names.insert(path.trim_start_matches("r#").to_owned()))
}

/// A macro among the expressions, whose arguments are tokens and may be parsed as anything.
fn call(call: &ast::MacroCall, names: &mut BTreeSet<String>) -> Option<()> {
    let known = |name: &str| NOTHING.contains(&name) || VALUE.contains(&name);
    let name = call.path()?.syntax().text().to_string();
    if !known(&name) || call.syntax().parent()?.kind() != SyntaxKind::MACRO_EXPR {
        return None;
    }
    let tree = call.token_tree()?;
    let all: Vec<SyntaxToken> = tokens(tree.syntax()).collect();
    for (n, token) in all.iter().enumerate() {
        let before = n.checked_sub(1).map(|n| &all[n]);
        let joint = |a: Option<&SyntaxToken>, b: Option<&SyntaxToken>| {
            a.zip(b).is_some_and(|(a, b)| a.kind() == T![&] && b.kind() == T![&] && a.text_range().end() == b.text_range().start())
        };
        // `a && b` borrows nothing, `&&b` does.
        let after_a_value = |t: Option<&SyntaxToken>| {
            t.is_some_and(|t| matches!(t.kind(), SyntaxKind::IDENT | T![self] | T![')'] | T![']'] | T![?]) || t.kind().is_literal())
        };
        match token.kind() {
            T![&&] if after_a_value(before) => {}
            T![&] if joint(Some(token), all.get(n + 1)) && after_a_value(before) => {}
            T![&] if joint(before, Some(token)) && after_a_value(n.checked_sub(2).map(|n| &all[n])) => {}
            T![&] | T![&&] | T![enum] => return None,
            // `vec![0; 4]`. Any other ends a statement.
            T![;] if name == "vec" && token.parent().as_ref() == Some(tree.syntax()) => {}
            T![;] => return None,
            T![!]
                if all.get(n + 1).is_some_and(|t| matches!(t.kind(), T!['('] | T!['['] | T!['{']))
                    && before.is_some_and(|t| t.kind() == SyntaxKind::IDENT) =>
            {
                let inner = before?.text();
                let path = n.checked_sub(2).is_some_and(|n| matches!(all[n].kind(), T![:] | T![::]));
                if path || !known(inner) {
                    return None;
                }
                names.insert(inner.to_owned());
            }
            _ => {}
        }
    }
    names.insert(name);
    Some(())
}

/// The names that macros of the workspace have, or may: one that it declares, imports or writes with another macro.
pub fn taken<'a>(files: impl Iterator<Item = &'a Outline>) -> BTreeSet<&'a str> {
    let mut out = BTreeSet::new();
    for unit in files.flat_map(|o| &o.units) {
        let mentions = |name: &str| unit.mentions.iter().any(|m| m == name);
        let all = match unit.kind {
            Kind::Use => true,
            Kind::MacroRules | Kind::Opaque => {
                // A macro that declares macros can call one by any word in it.
                if mentions("macro_rules") {
                    out.extend(unit.mentions.iter().map(String::as_str));
                }
                true
            }
            Kind::Fn => ["proc_macro", "proc_macro_attribute", "proc_macro_derive"].iter().any(|a| mentions(a)),
            _ => false,
        };
        if all {
            out.extend(unit.defines.iter().map(String::as_str));
            // `#[proc_macro_derive(Name, attributes(helper))]`.
            if unit.kind == Kind::Fn {
                out.extend(unit.mentions.iter().map(String::as_str));
            }
        }
    }
    out
}

/// The macros that an item declares inside of a body are seen there alone, and [`silent`] refuses such an item.
#[cfg(test)]
mod tests {
    use super::super::outline::outline;
    use super::taken;

    /// For each item of a text, the names that it is silent by.
    fn of(text: &str) -> Vec<Option<Vec<String>>> {
        outline("a.rs", text).units.into_iter().map(|u| u.silent).collect()
    }

    fn is_silent(text: &str) -> bool {
        of(text)[0].is_some()
    }

    #[test]
    fn what_no_lint_can_fire_in_is_silent() {
        for text in [
            "use a::b;",
            "use a::b as c;",
            "fn f() { use a::b; b(c) }",
            "pub struct S { a: &'static str }",
            "enum E { A, B }",
            "enum E { A([u8; 900]) }",
            "fn f(a: &S) -> u8 { let x = a.b(c); x.y }",
            "fn f() { a = b(); a += c; _ = d(); while x() {} for y in z() { return; } }",
            "fn f() { if a { b() } else { c() } }",
            "fn f() { assert_eq!(a.b(), 1, \"{c}\"); assert!(a && b(c) && !d); println!(\"&\"); let v = vec![0; 4]; }",
            "fn f() { assert!(matches!(a, B | C)); assert!(a != (b)); }",
            "#[inline] #[cfg_attr(x, must_use)] #[rustfmt::skip] fn f() { #[allow(x)] let a = 1; }",
        ] {
            assert!(is_silent(text), "{text}");
        }
    }

    #[test]
    fn what_a_lint_can_fire_in_is_not() {
        for text in [
            "enum E { A([u8; 900]), B }",
            "fn f() { a.unwrap() }",
            "fn f() { a.map(Result::unwrap_err) }",
            "fn f() { a.r#clone() }",
            "fn f() { g(&a) }",
            "fn f() { let ref a = b; }",
            "fn f() { g(); }",
            "fn f() { a == b; }",
            "fn f() { if a { b() } else { c() }; }",
            "fn f() { loop { break g() }; }",
            "fn f() { g()?; }",
            "fn f() { format!(\"\"); }",
            "fn f() { other!() }",
            "fn f() { std::println!() }",
            "fn f() { assert!(g(&a)) }",
            "fn f() { assert!(a == &&b) }",
            "fn f() { assert!({ g(); true }) }",
            "fn f() { assert!(other!(a)) }",
            "fn f() { assert!(x::matches!(a, b)) }",
            "fn f() { assert!(a.unwrap()) }",
            "fn f() { vec![{ g(); 1 }] }",
            "fn f() { matches!(a, Some(ref b)) }",
            "fn f() { enum E { A(u8), B } }",
            "fn f() { macro_rules! assert { () => {} } assert!() }",
            "fn f() { use a::b as assert; assert!(c) }",
            "fn f() { use a::{b, c as assert}; assert!(d) }",
            "const C: () = { use a::b as assert; assert!(c) };",
            "type T = [u8; { g(); 1 }];",
            "const C: u8 = a.unwrap();",
            "#[tokio::test] async fn f() {}",
            "#[a::b] mod m { fn f() {} }",
            "#[a::b] impl S { fn f() {} }",
        ] {
            assert!(!of(text).iter().any(Option::is_some), "{text}");
        }
    }

    #[test]
    fn an_item_says_which_names_must_be_stds() {
        let names = |text: &str| of(text)[0].clone().expect("a silent item").join(" ");
        assert_eq!(names("#[test] fn f() { assert!(matches!(a, B)); }"), "assert matches test");
        assert_eq!(names("#[derive(A)] #[serde(b)] struct S { #[c::d] e: u8 }"), "derive serde");
        assert_eq!(names("#[cfg_attr(x, instrument)] mod m { fn f() {} }"), "instrument");
    }

    /// A function in an `impl` or a trait is an item of its own, and so is what is around it.
    #[test]
    fn a_function_does_not_speak_for_its_impl() {
        let silent = |text: &str| of(text).iter().map(Option::is_some).collect::<Vec<_>>();
        assert_eq!(silent("impl S { fn f() { g(); } fn h() {} }"), [true, false, true]);
        assert_eq!(silent("impl S { const C: u8 = a.unwrap(); fn h() {} }"), [false, true]);
        assert_eq!(silent("trait T { fn f() { g(); } fn h(); }"), [true, false, true]);
    }

    #[test]
    fn a_name_that_a_macro_of_the_workspace_may_have_is_taken() {
        let has = |text: &str, name: &str| taken([&outline("a.rs", text)].into_iter()).contains(name);
        for text in [
            "macro_rules! assert { () => {} }",
            "use a::assert;",
            "use a::b as assert;",
            "#[proc_macro_attribute] pub fn assert(a: T, b: T) -> T { b }",
            "#[proc_macro_derive(X, attributes(assert))] pub fn x(a: T) -> T { a }",
            "macro_rules! make { ($n:ident) => { macro_rules! assert { () => {} } } }",
        ] {
            assert!(has(text, "assert"), "{text}");
        }
        assert!(!has("fn assert() {} mod m { fn f() { assert!(a) } }", "assert"));
    }
}
