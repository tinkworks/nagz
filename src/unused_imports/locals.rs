//! What a body has for a name, which hides an import of it: a variable, a parameter, and an item among the statements.
//!
//! rustc looks for a name from the inside out, and an import that is called as a variable is no more used by it than one that nothing names. What
//! can't be told is no local here, so that the import counts as used.

use super::{Code, Import, Seen, Spot, VALUES, Written, before, has_a_call, is_std, spaces_of_green};
use crate::outline::segments;
use crate::printing::keeps_arguments;
use crate::syntax::bare;
use crate::syntax::impls::may_be_rewritten;
use crate::syntax::uses::is_primitive;
use ra_ap_syntax::ast::{self, AstNode, HasLoopBody, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use rowan::{GreenNodeData, GreenToken, GreenTokenData};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// What is known of the bodies of a file so far.
#[derive(Default)]
pub(super) struct Bodies {
    blocks: RefCell<HashMap<SyntaxNode, Rc<Block>>>,
    /// Whether an attribute on an item, or around it, may be a macro.
    rewritten: RefCell<HashMap<SyntaxNode, bool>>,
}

/// The names that a block's own statements have in every build, in order, each where it was written.
#[derive(Default)]
struct Block {
    /// With where the `let` that binds it ends, from the block's start: what is after the first has that variable, or a later one.
    lets: Vec<(GreenToken, TextSize)>,
    /// With the namespaces that the item has its name in, before it too.
    items: Vec<(GreenToken, u8)>,
    /// Whether one of the statements is the call of a macro.
    calls: bool,
}

impl Block {
    /// By the green tree, as most blocks have neither what is asked for nor a node made yet.
    fn new(list: &SyntaxNode) -> Block {
        let mut block = Block { calls: has_a_call(list.green()), ..Block::default() };
        let mut end = TextSize::from(0);
        for child in list.green().children() {
            end += child.text_len();
            let NodeOrToken::Node(statement) = child else { continue };
            if kind_of(statement) == SyntaxKind::LET_STMT {
                let mut parts = statement.children().filter_map(NodeOrToken::into_node);
                // An attribute is before the pattern.
                let pat = parts.find(|n| kind_of(n) == SyntaxKind::ATTR || ast::Pat::can_cast(kind_of(n)));
                let known = block.lets.len();
                if !pat.is_some_and(|pat| bound(pat, &mut |name| block.lets.push((name.to_owned(), end)))) {
                    block.lets.truncate(known);
                }
                continue;
            }
            let spaces = spaces_of_green(statement);
            let mut parts = statement.children().filter_map(NodeOrToken::into_node).map(|n| (kind_of(n), n));
            let name = if spaces == 0 { None } else { parts.find(|(kind, _)| matches!(kind, SyntaxKind::ATTR | SyntaxKind::NAME)) };
            if let Some((SyntaxKind::NAME, name)) = name {
                block.items.extend(name.children().filter_map(NodeOrToken::into_token).map(|name| (name.to_owned(), spaces)));
            }
        }
        // The sort keeps the order of one name's.
        block.lets.sort_by(|(a, _), (b, _)| bare(a.text()).cmp(bare(b.text())));
        block.items.sort_by(|(a, _), (b, _)| bare(a.text()).cmp(bare(b.text())));
        block
    }

    /// Where the first `let` of `name` ends.
    fn first_let(&self, name: &str) -> Option<TextSize> {
        let at = self.lets.partition_point(|(of, _)| bare(of.text()) < name);
        self.lets.get(at).filter(|(of, _)| bare(of.text()) == name).map(|(_, end)| *end)
    }

    /// The namespaces that the items called `name` have it in.
    fn spaces(&self, name: &str) -> u8 {
        let from = self.items.partition_point(|(of, _)| bare(of.text()) < name);
        self.items[from..].iter().take_while(|(of, _)| bare(of.text()) == name).fold(0, |all, (_, spaces)| all | spaces)
    }
}

fn kind_of(node: &GreenNodeData) -> SyntaxKind {
    SyntaxKind::from(node.kind().0)
}

/// Calls `found` with each name that a pattern binds, or may: one that is a constant's is that for what is in its reach too, and its own place
/// says so. Whether that is all: not of a pattern with an attribute, as a `cfg`, on it or in it.
fn bound<'g>(pat: &'g GreenNodeData, found: &mut dyn FnMut(&'g GreenTokenData)) -> bool {
    match kind_of(pat) {
        SyntaxKind::ATTR => return false,
        SyntaxKind::NAME => {
            pat.children().filter_map(NodeOrToken::into_token).for_each(found);
            return true;
        }
        _ => {}
    }
    pat.children().filter_map(NodeOrToken::into_node).all(|part| bound(part, found))
}

/// Whether `pat`, or a list of parameters, binds `name`.
fn has(pat: &GreenNodeData, name: &str) -> bool {
    let mut is_there = false;
    bound(pat, &mut |of| is_there |= bare(of.text()) == name) && is_there
}

fn binds(pat: Option<ast::Pat>, name: &str) -> bool {
    pat.is_some_and(|pat| has(pat.syntax().green(), name))
}

/// Whether a parameter of the function or the closure `of` is `name`. One with an attribute may be in some builds alone.
fn has_a_parameter(of: &SyntaxNode, name: &str) -> bool {
    let of = of.green();
    let lists = of.children().filter_map(NodeOrToken::into_node).filter(|n| kind_of(n) == SyntaxKind::PARAM_LIST);
    let mut params = lists.flat_map(GreenNodeData::children).filter_map(NodeOrToken::into_node).filter(|n| kind_of(n) == SyntaxKind::PARAM);
    params.any(|param| {
        let mut parts = param.children().filter_map(NodeOrToken::into_node);
        parts.find(|n| kind_of(n) == SyntaxKind::ATTR || ast::Pat::can_cast(kind_of(n))).is_some_and(|pat| has(pat, name))
    })
}

/// Whether a `let` of the condition `of` binds `name` for what is after it: `let Some(a) = b && let Some(c) = a`.
fn condition_binds(of: Option<ast::Expr>, name: &str) -> bool {
    let mut left: Vec<ast::Expr> = of.into_iter().collect();
    while let Some(expr) = left.pop() {
        match expr {
            ast::Expr::LetExpr(of) if binds(of.pat(), name) => return true,
            ast::Expr::BinExpr(of) if is_an_and(&of) => left.extend(of.lhs().into_iter().chain(of.rhs())),
            _ => {}
        }
    }
    false
}

fn is_an_and(of: &ast::BinExpr) -> bool {
    of.op_kind() == Some(ast::BinaryOp::LogicOp(ast::LogicOp::And))
}

/// Whether `scope` binds `name` for its part `child`, where that isn't by a statement.
fn is_bound_by(scope: &SyntaxNode, child: &SyntaxNode, name: &str) -> bool {
    let is_child = |of: Option<&SyntaxNode>| of == Some(child);
    match scope.kind() {
        SyntaxKind::FN => child.kind() == SyntaxKind::BLOCK_EXPR && has_a_parameter(scope, name),
        SyntaxKind::CLOSURE_EXPR => {
            let Some(of) = ast::ClosureExpr::cast(scope.clone()) else { return false };
            is_child(of.body().as_ref().map(AstNode::syntax)) && has_a_parameter(scope, name)
        }
        SyntaxKind::MATCH_ARM => {
            let Some(of) = ast::MatchArm::cast(scope.clone()) else { return false };
            let in_guard = child.kind() == SyntaxKind::MATCH_GUARD;
            let in_body = is_child(of.expr().as_ref().map(AstNode::syntax));
            (in_guard || in_body) && binds(of.pat(), name) || in_body && condition_binds(of.guard().and_then(|g| g.condition()), name)
        }
        SyntaxKind::FOR_EXPR => {
            let Some(of) = ast::ForExpr::cast(scope.clone()) else { return false };
            is_child(of.loop_body().as_ref().map(AstNode::syntax)) && binds(of.pat(), name)
        }
        SyntaxKind::WHILE_EXPR => {
            let Some(of) = ast::WhileExpr::cast(scope.clone()) else { return false };
            is_child(of.loop_body().as_ref().map(AstNode::syntax)) && condition_binds(of.condition(), name)
        }
        SyntaxKind::IF_EXPR => {
            let Some(of) = ast::IfExpr::cast(scope.clone()) else { return false };
            is_child(of.then_branch().as_ref().map(AstNode::syntax)) && condition_binds(of.condition(), name)
        }
        SyntaxKind::BIN_EXPR => {
            let Some(of) = ast::BinExpr::cast(scope.clone()).filter(is_an_and) else { return false };
            is_child(of.rhs().as_ref().map(AstNode::syntax)) && condition_binds(of.lhs(), name)
        }
        _ => false,
    }
}

/// Whether the name of `pat` is a new variable and not a constant that it is compared with. Where only one value is left out, `import` may be a constant.
fn is_new(pat: &ast::IdentPat, import: &Import<'_>) -> bool {
    if pat.ref_token().is_some() || pat.mut_token().is_some() || pat.at_token().is_some() {
        return true;
    }
    if pat.name().is_none_or(|name| bare(name.text()).starts_with(char::is_uppercase)) {
        return false;
    }
    // std has no constant with a small letter. A `let` with one of another crate's or this one's doesn't compile.
    let takes_all = || {
        let holder = pat.syntax().ancestors().skip(1).find(|a| !ast::Pat::can_cast(a.kind()) && !is_of_a_pattern(a.kind()));
        holder.is_some_and(|of| match of.kind() {
            SyntaxKind::PARAM | SyntaxKind::FOR_EXPR => true,
            SyntaxKind::LET_STMT => ast::LetStmt::cast(of).is_some_and(|of| of.let_else().is_none()),
            _ => false,
        })
    };
    is_std(import.path) || takes_all()
}

/// The nodes between a pattern and those in it.
fn is_of_a_pattern(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::RECORD_PAT_FIELD | SyntaxKind::RECORD_PAT_FIELD_LIST)
}

/// Whether `token`, in the arguments of a macro, stands for a value there: in those of std's macros alone, with no item in them.
fn is_a_value_in_tokens(token: &SyntaxToken) -> bool {
    let mut trees = token.parent_ancestors().filter(|a| a.kind() == SyntaxKind::TOKEN_TREE).peekable();
    while let Some(tree) = trees.next() {
        let name = if trees.peek().is_some() {
            // Brackets in the arguments, which may be of another call.
            let bang = tree.first_token().and_then(|open| before(&open)).filter(|t| t.text() == "!");
            let Some(name) = bang.and_then(|t| before(&t)).filter(|t| t.kind() == SyntaxKind::IDENT) else { continue };
            name.text().to_string()
        } else {
            let path = tree.parent().and_then(ast::MacroCall::cast).and_then(|call| call.path());
            let Some([name]) = path.and_then(|path| segments(&path)).and_then(|names| <[String; 1]>::try_from(names).ok()) else {
                return false;
            };
            name
        };
        if !keeps_arguments(&name) {
            return false;
        }
        if trees.peek().is_none() {
            let mut tokens = tree.descendants_with_tokens().filter_map(NodeOrToken::into_token);
            let begins_an_item = |t: SyntaxToken| {
                matches!(t.text(), "const" | "enum" | "fn" | "impl" | "mod" | "static" | "struct" | "trait" | "type" | "use")
            };
            if tokens.any(begins_an_item) {
                return false;
            }
        }
    }
    if token.kind() == SyntaxKind::STRING {
        return true;
    }
    !may_be_a_type(token) && !is_primitive(token.text())
}

/// Whether `token`, in the arguments of a macro, may stand for a type by what is around it: `a as *const name`, `f::<(u8, name)>()` and
/// `name { a: 1 }`.
fn may_be_a_type(token: &SyntaxToken) -> bool {
    let mut after = std::iter::successors(token.next_token(), SyntaxToken::next_token);
    if after.find(|t| !t.kind().is_trivia()).is_some_and(|t| t.text() == "{") {
        return true;
    }
    let begins_one = |t: &SyntaxToken| {
        t.kind() == SyntaxKind::LIFETIME_IDENT
            || matches!(t.text(), ":" | "::" | "as" | "dyn" | "const" | "mut" | "&" | "&&")
            || ends_an_arrow(t)
    };
    // A tuple or an array is a type where it is in the place of one. A call's arguments and what is in braces are not.
    let brackets = token.parent_ancestors().take_while(|a| {
        let open = a.first_token().filter(|open| a.kind() == SyntaxKind::TOKEN_TREE && matches!(open.text(), "(" | "["));
        open.and_then(|open| before(&open)).is_some_and(|t| t.text() != "!")
    });
    let mut all = std::iter::once(NodeOrToken::Token(token.clone())).chain(brackets.map(NodeOrToken::Node));
    all.any(|part| {
        let first = match &part {
            NodeOrToken::Token(token) => Some(token.clone()),
            NodeOrToken::Node(tree) => tree.first_token(),
        };
        first.and_then(|t| before(&t)).is_some_and(|t| begins_one(&t)) || is_after_an_open_angle(&part)
    })
}

/// Whether `token` is the `>` of a `->`, which the parser leaves as two tokens in the arguments of a macro.
fn ends_an_arrow(token: &SyntaxToken) -> bool {
    token.text() == ">" && token.prev_token().is_some_and(|t| t.text() == "-")
}

/// Whether a `<` is open before `part` among the tokens beside it. That may be a comparison too: nothing in tokens tells.
fn is_after_an_open_angle(part: &NodeOrToken<SyntaxNode, SyntaxToken>) -> bool {
    let (list, at) = match part {
        NodeOrToken::Token(token) => (token.parent(), token.text_range().start()),
        NodeOrToken::Node(tree) => (tree.parent(), tree.text_range().start()),
    };
    let beside = list.into_iter().flat_map(|list| list.children_with_tokens()).take_while(|p| p.text_range().start() < at);
    let open = beside.filter_map(NodeOrToken::into_token).fold(0_usize, |open, t| match t.text() {
        "<" => open + 1,
        "<<" => open + 2,
        ">" if !ends_an_arrow(&t) => open.saturating_sub(1),
        ">>" => open.saturating_sub(2),
        _ => open,
    });
    open > 0
}

/// Whether the arguments of a macro that `token` is in call another that isn't known to leave them what they are, which may write a glob.
fn is_beside_a_call(token: &SyntaxToken) -> bool {
    let Some(all) = token.parent_ancestors().filter(|a| a.kind() == SyntaxKind::TOKEN_TREE).last() else { return false };
    let mut bangs = all.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| t.text() == "!");
    bangs.any(|t| before(&t).is_some_and(|name| name.kind() == SyntaxKind::IDENT && !keeps_arguments(name.text())))
}

/// What a name in a body is to an import called so.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Local {
    /// It may be the import, as far as the body says.
    No,
    /// The body has something nearer.
    Yes,
    /// The same, unless a macro that is called nearer than that writes a glob, which only the crate can say.
    UnlessByAMacro,
}

impl Code {
    /// Whether `spot` is a name that the body around it has for something nearer than `import`.
    pub(super) fn local(&self, spot: &Spot, import: &Import<'_>) -> Local {
        if spot.in_a_macro || import.is_a_macro || !matches!(spot.how, Written::Alone) {
            return Local::No;
        }
        let local = self.nearer(spot, import);
        if local != Local::No && self.is_rewritten(&spot.node) { Local::No } else { local }
    }

    fn nearer(&self, spot: &Spot, import: &Import<'_>) -> Local {
        if let Some(pat) = spot.node.parent().and_then(ast::IdentPat::cast) {
            return if is_new(&pat, import) { Local::Yes } else { Local::No };
        }
        let is_in_tokens = spot.is_in_tokens();
        // What a macro's arguments have is asked about only where something has the name.
        let told = |passes_a_call: bool| {
            if is_in_tokens && (spot.spaces() & VALUES == 0 || !is_a_value_in_tokens(&spot.token)) {
                Local::No
            } else if passes_a_call || (is_in_tokens && is_beside_a_call(&spot.token)) {
                Local::UnlessByAMacro
            } else {
                Local::Yes
            }
        };
        let wanted = if is_in_tokens { VALUES } else { spot.spaces() };
        // `a` and `a()`, but no pattern, where a variable has no place.
        let is_of_a_path = |a: &SyntaxNode| matches!(a.kind(), SyntaxKind::NAME_REF | SyntaxKind::PATH_SEGMENT | SyntaxKind::PATH);
        let is_an_expression = || spot.node.ancestors().find(|a| !is_of_a_path(a)).is_some_and(|a| a.kind() == SyntaxKind::PATH_EXPR);
        // One with a capital letter is taken for a constant or a type.
        let may_be_a_variable = wanted == VALUES && !import.name.starts_with(char::is_uppercase);
        let mut sees_variables = may_be_a_variable && (is_in_tokens || is_an_expression());
        let mut passes_a_call = false;
        let mut child = spot.node.clone();
        for scope in spot.node.ancestors().skip(1) {
            if sees_variables && is_bound_by(&scope, &child, import.name) {
                return told(passes_a_call);
            }
            if scope.kind() == SyntaxKind::STMT_LIST {
                let block =
                    self.bodies.blocks.borrow_mut().entry(scope.clone()).or_insert_with_key(|list| Rc::new(Block::new(list))).clone();
                if sees_variables
                    && block.first_let(import.name).is_some_and(|end| scope.text_range().start() + end <= child.text_range().start())
                {
                    return told(passes_a_call);
                }
                // The import is an item of this block, and what is around that is further out.
                if matches!(import.seen, Seen::Own(of, _) if of.list == scope) {
                    return Local::No;
                }
                if wanted & !block.spaces(import.name) == 0 {
                    return told(passes_a_call);
                }
                // A glob here is nearer than all that is further out, and may give the import.
                if self.glob_lists.contains(&scope) || self.has_a_glob_in_tokens_in(scope.text_range()) {
                    return Local::No;
                }
                passes_a_call |= block.calls;
            }
            if matches!(scope.kind(), SyntaxKind::MODULE | SyntaxKind::SOURCE_FILE) {
                return Local::No;
            }
            // An item in a body sees the items there, but no variable.
            sees_variables &= scope.kind() == SyntaxKind::MACRO_CALL || !ast::Item::can_cast(scope.kind());
            child = scope;
        }
        Local::No
    }

    /// Whether an attribute around `node` may be a macro, which may ask for an import by the name of a parameter, as rstest's does.
    fn is_rewritten(&self, node: &SyntaxNode) -> bool {
        let Some(item) = node.ancestors().find(|a| ast::Item::can_cast(a.kind()) && a.kind() != SyntaxKind::MACRO_CALL) else {
            return false;
        };
        *self.bodies.rewritten.borrow_mut().entry(item).or_insert_with_key(may_be_rewritten)
    }
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found;

    /// Whether `use self::x::name;` is unused beside `code`, in its own module and in one that has it by a glob.
    fn is_unused(code: &str) -> [bool; 2] {
        let x = "mod x { pub fn name() -> u8 { 1 } }\nuse self::x::name;\n";
        let own = format!("{x}{code}\n");
        let below = format!("{x}mod a;\n");
        let of = |files: &[(&str, &str)]| found(files, Lint::UnusedImports).iter().any(|at| at.contains("lib.rs:2"));
        [of(&[("src/lib.rs", &own)]), of(&[("src/lib.rs", &below), ("src/a.rs", &format!("use super::*;\n{code}\n"))])]
    }

    // tests/props/vs_clippy.rs compares what a body can have with real clippy. These are the ones that nagz is silent of, or has to be.

    #[test]
    fn what_may_ask_for_the_import_is_a_use() {
        for code in [
            // A macro may take a parameter for the name of a function, as rstest's fixtures are.
            "#[rstest] pub fn f(name: u8) -> u8 { name }",
            "#[other::cases] mod c { pub use super::*; pub fn f(name: u8) -> u8 { name } }",
            "#[cfg_attr(all(), rstest)] pub fn f(name: u8) -> u8 { name }",
            // Only std's macros are known to leave a name what it is.
            "pub fn f(name: u8) { other!(name); }",
            "pub fn f(name: u8) { println!(\"{}\", other!(name)); }",
            "pub fn f(name: u8) { other::println!(\"{}\", name); }",
            "pub fn f(name: u8) { println!(\"{}\", { fn g() -> u8 { name() } g() + name }); }",
            // It may be a constant that the value is compared with.
            "pub fn f(a: Option<u8>) -> u8 { match a { Some(name) => name, None => 0 } }",
            "pub fn f(a: Option<u8>) -> u8 { let Some(name) = a else { return 0 }; name }",
            // Only some builds have the variable, or that can't be told.
            "pub fn f(#[cfg(feature = \"x\")] name: fn() -> u8) -> u8 { name() }",
            "pub fn f() -> u8 { #[cfg(feature = \"x\")] let name = || 1; name() }",
            "pub fn f() -> u8 { #[cfg(feature = \"x\")] fn name() -> u8 { 1 } name() }",
        ] {
            assert_eq!(is_unused(code), [false; 2], "{code}");
        }
    }

    #[test]
    fn a_glob_in_a_body_may_give_a_private_function() {
        let is_dead = |body: &str| {
            let code = format!("fn name() -> u8 {{ 1 }}\npub mod m {{ pub fn f(name: u8) -> u8 {{ {body} }} }}\n");
            !found(&[("src/lib.rs", &code)], Lint::DeadCode).is_empty()
        };
        assert!(is_dead("name"));
        assert!(!is_dead("use super::*; name()"));
    }

    #[test]
    fn an_attribute_of_the_compilers_leaves_a_parameter_what_it_is() {
        for code in [
            "#[inline] pub fn f(name: u8) -> u8 { name }",
            "#[test] fn f() { let name = 1; assert_eq!(name, 1, \"{name}\"); }",
            "#[allow(unused)] pub mod c { pub use super::*; pub fn f(name: u8) -> u8 { name } }",
            "pub fn f(r#name: u8) -> u8 { name }",
        ] {
            assert_eq!(is_unused(code), [true; 2], "{code}");
        }
    }
}
