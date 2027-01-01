//! `undocumented_unsafe_blocks`: an `unsafe` block or an `unsafe impl` with no `// SAFETY:` comment.
//!
//! clippy reads the text above the block, in lines, from the line after where the function (or the item before) starts to
//! the line before the block. This does the same, from the tokens, going up from the block only as far as it needs.

use super::{Place, Sink};
use crate::config::Loaded;
use crate::source::head_start;
use crate::syntax::impls::built_in;
use crate::syntax::scan::is_the_root;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, BinaryOp};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};
use std::collections::VecDeque;

/// Run the lint on `node`, a block. Not in the arguments of a macro, where the text above isn't the file's.
pub(super) fn block(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if outside.is_some() {
        return;
    }
    let Some(this) = ast::BlockExpr::cast(node.clone()) else { return };
    if this.unsafe_token().is_none() {
        return;
    }
    let Some(root) = node.ancestors().last() else { return };
    let text = Text { root, accept_attributes: config.accept_comment_above_attributes };
    let floor = body_floor(node, config);
    let at = head_start(node);
    if text.has_comment(at, &floor) || has_inner_comment(&this) {
        return;
    }
    if config.accept_comment_above_statement && statement_start(node).is_some_and(|start| text.has_comment(start, &floor)) {
        return;
    }
    sink(Lint::UndocumentedUnsafeBlocks, node, at, "unsafe block missing a safety comment".into());
}

/// Run the lint on `node`, an `impl`.
pub(super) fn unsafe_impl(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if outside.is_some() {
        return;
    }
    let Some(this) = ast::Impl::cast(node.clone()) else { return };
    if this.unsafe_token().is_none() || this.for_token().is_none() {
        return;
    }
    let Some(floor) = item_floor(node, config) else { return };
    let Some(root) = node.ancestors().last() else { return };
    let text = Text { root, accept_attributes: config.accept_comment_above_attributes };
    let at = head_start(node);
    if !text.has_comment(at, &floor) {
        sink(Lint::UndocumentedUnsafeBlocks, node, at, "unsafe impl missing a safety comment".into());
    }
}

/// Is there a `SAFETY:` comment for the `unsafe` that a macro writes from what is at `start` in `root`, a file or a definition? What a macro writes has no
/// comments. This takes one in the lines right above, as clippy does, any one between there and the end of the statement or the item before, and one right
/// after the block's `{`, so it may take one that clippy doesn't.
pub(crate) fn may_be_explained(root: &SyntaxNode, start: TextSize) -> bool {
    use SyntaxKind as K;
    let Some(first) = root.token_at_offset(start).right_biased() else { return false };
    let text = Text { root: root.clone(), accept_attributes: true };
    if text.has_comment(start, &Floor::Start) {
        return true;
    }
    let is_one = |t: &SyntaxToken| t.kind() == K::COMMENT && t.text().to_ascii_uppercase().contains("SAFETY:");
    // What is in brackets that close before the `unsafe` is passed over.
    let above = std::iter::successors(first.prev_token(), |t| opening(t).unwrap_or_else(|| t.clone()).prev_token());
    let mut inside = std::iter::successors(first.next_token(), SyntaxToken::next_token).filter(|t| t.kind() != K::WHITESPACE);
    crate::work::counted(above).take_while(|t| !ends_a_statement(t)).any(|t| is_one(&t))
        || inside.next().is_some_and(|t| t.kind() == K::L_CURLY) && inside.next().is_some_and(|t| is_one(&t))
}

/// The bracket that `token` closes, if it is one that closes. Not that of a `$(..)`, which may hold statements that end.
fn opening(token: &SyntaxToken) -> Option<SyntaxToken> {
    use SyntaxKind as K;
    let opens = match token.kind() {
        K::R_PAREN => K::L_PAREN,
        K::R_BRACK => K::L_BRACK,
        K::R_CURLY => K::L_CURLY,
        _ => return None,
    };
    token.parent()?.children_with_tokens().filter_map(NodeOrToken::into_token).find(|t| t.kind() == opens && !is_repeated(t))
}

/// Whether the bracket `token` is that of a `$(..)`.
fn is_repeated(token: &SyntaxToken) -> bool {
    token.prev_token().is_some_and(|t| t.kind() == SyntaxKind::DOLLAR)
}

/// Whether the statement or the item before ends with `token`, a `;` or a `}`. The one in `[u8; 4]` ends none, nor do those of
/// `[unsafe { a }, unsafe { b }]` and of `S { a }.b`. Where it can't be told, as in `{ a } * b`, it is taken to end none.
fn ends_a_statement(token: &SyntaxToken) -> bool {
    use SyntaxKind as K;
    match token.kind() {
        K::SEMICOLON => token.parent().is_none_or(|n| is_in_statements(&n)),
        K::R_CURLY => {
            // A token tree has the `::` of a path as two `:`, and a path starts a statement. The `:` of `S { a }: S` is one alone.
            let is_a_type_s = |t: &SyntaxToken| t.kind() == K::COLON && t.next_token().is_none_or(|n| n.kind() != K::COLON);
            let goes_on = |t: SyntaxToken| {
                matches!(
                    t.kind(),
                    K::AMP
                        | K::AS_KW
                        | K::BANG
                        | K::CARET
                        | K::COMMA
                        | K::DOT
                        | K::ELSE_KW
                        | K::EQ
                        | K::L_ANGLE
                        | K::MINUS
                        | K::PERCENT
                        | K::PIPE
                        | K::PLUS
                        | K::QUESTION
                        | K::R_ANGLE
                        | K::SLASH
                        | K::STAR
                )
            };
            let mut after = std::iter::successors(token.next_token(), SyntaxToken::next_token);
            !after.find(|t| !t.kind().is_trivia()).is_some_and(|t| is_a_type_s(&t) || goes_on(t))
                && token.parent().and_then(|n| n.parent()).is_none_or(|n| is_in_statements(&n))
        }
        _ => false,
    }
}

/// Whether the nearest brackets around what is right in `node` may hold statements or items: braces, those of a macro's call or of a rule, and a `$(..)`.
fn is_in_statements(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let opens = |n: &SyntaxNode| {
        let first = n.first_child_or_token()?.kind();
        matches!(first, K::L_PAREN | K::L_BRACK | K::L_CURLY).then(|| (n.clone(), first))
    };
    let Some((around, bracket)) = crate::work::counted(node.ancestors()).find_map(|n| opens(&n)) else { return true };
    let is_of_a_macro = || {
        let parent = around.parent();
        let is_a_rule = |n: &SyntaxNode| n.parent().is_some_and(|n| matches!(n.kind(), K::MACRO_RULES | K::MACRO_DEF));
        around.kind() == K::TOKEN_TREE
            && (parent.is_some_and(|n| n.kind() == K::MACRO_CALL || is_a_rule(&n)) || around.first_token().is_some_and(|t| is_repeated(&t)))
    };
    bracket == K::L_CURLY || is_of_a_macro()
}

/// Where the text that may have the comment starts: the lines after the one that this is on.
pub(in crate::syntax) enum Floor {
    /// The first line of the file is one of them.
    Start,
    At(TextSize),
    /// clippy can't tell, and takes it that there is a comment.
    Found,
    /// There is no text to look in.
    Never,
}

/// Where clippy's `get_body_search_span` starts for the block `node`: the item that it is in, or for a `const` or a
/// `static` of a module, after the item before it. For one right in the root of a crate that is the first token of the file.
fn body_floor(node: &SyntaxNode, config: &Config) -> Floor {
    use SyntaxKind as K;
    for a in crate::work::counted(node.ancestors().skip(1)) {
        match a.kind() {
            K::CONST | K::STATIC => match a.parent() {
                Some(p) if p.kind() == K::SOURCE_FILE && is_the_root() => return first_token(&p).map_or(Floor::Found, Floor::At),
                Some(p) if p.kind() == K::SOURCE_FILE => {
                    return kept_before(&a, config).map_or(Floor::Found, |p| Floor::At(p.text_range().end()));
                }
                Some(p) if p.kind() == K::ITEM_LIST => return after_previous_item(&a, &p, config),
                _ => {}
            },
            kind if ast::Item::can_cast(kind) => return Floor::At(head_start(&a)),
            _ => {}
        }
    }
    Floor::Never
}

/// Where the first token of the file `root` is that rustc keeps: a doc comment is one, and another comment isn't.
fn first_token(root: &SyntaxNode) -> Option<TextSize> {
    let mut tokens = crate::work::counted(std::iter::successors(root.first_token(), SyntaxToken::next_token));
    // A doc comment is of another kind.
    let is_kept = |t: &SyntaxToken| !matches!(t.kind(), SyntaxKind::COMMENT | SyntaxKind::SHEBANG | SyntaxKind::WHITESPACE);
    tokens.find(is_kept).map(|t| t.text_range().start())
}

/// Where clippy looks for a comment above the item `item`, which is right in a file. `None` where it can't tell, and so says nothing: for the first item of
/// a file that a `mod` loads, or that isn't seen loaded. Before the first item of a crate rustc puts one of its own, with no place in the file, for which clippy
/// takes the start of the first file that it has loaded. An empty `clippy.toml` has no line there.
pub(in crate::syntax) fn floor_in_a_file(item: &SyntaxNode, config: &Config) -> Option<Floor> {
    match kept_before(item, config) {
        Some(before) => Some(Floor::At(before.text_range().end())),
        None => (is_the_root() && config.loaded != Loaded::Empty).then_some(Floor::Start),
    }
}

/// The item before `item` that no `cfg` is known to leave out here of both builds. Where `item` itself is left out it is the one before, whatever that is: each of
/// many such would look past all the others.
fn kept_before(item: &SyntaxNode, config: &Config) -> Option<SyntaxNode> {
    let is_kept = |i: &SyntaxNode| built_in(i, config) != [Some(false); 2];
    let before = previous_item(item)?;
    if is_kept(&before) || !is_kept(item) {
        return Some(before);
    }
    std::iter::successors(previous_item(&before), previous_item).find(is_kept)
}

/// Where clippy looks for a comment above the item `node`, from the item before it, or from where the module starts.
fn item_floor(node: &SyntaxNode, config: &Config) -> Option<Floor> {
    use SyntaxKind as K;
    let parent = node.parent()?;
    match parent.kind() {
        K::SOURCE_FILE => floor_in_a_file(node, config),
        K::ITEM_LIST => Some(after_previous_item(node, &parent, config)),
        K::STMT_LIST => parent.parent().map(|block| Floor::At(head_start(&block))),
        _ => None,
    }
}

/// After the item before `item`, or at the start of the module whose items `list` is.
pub(in crate::syntax) fn after_previous_item(item: &SyntaxNode, list: &SyntaxNode, config: &Config) -> Floor {
    match kept_before(item, config) {
        Some(p) => Floor::At(p.text_range().end()),
        None => list.parent().map_or(Floor::Never, |module| Floor::At(head_start(&module))),
    }
}

fn previous_item(node: &SyntaxNode) -> Option<SyntaxNode> {
    crate::work::counted(std::iter::successors(node.prev_sibling(), SyntaxNode::prev_sibling)).find(|n| ast::Item::can_cast(n.kind()))
}

/// `unsafe { // SAFETY: ..`, or `/* SAFETY: ..`.
fn has_inner_comment(block: &ast::BlockExpr) -> bool {
    use SyntaxKind as K;
    let Some(keyword) = block.unsafe_token() else { return false };
    #[expect(clippy::redundant_closure_for_method_calls, reason = "the path of the method is ambiguous")]
    let mut after =
        std::iter::successors(keyword.next_sibling_or_token(), |e| e.next_sibling_or_token()).skip_while(|e| e.kind() == K::WHITESPACE);
    let Some(NodeOrToken::Node(list)) = after.next().filter(|e| e.kind() == K::STMT_LIST) else { return false };
    let mut inside = list.children_with_tokens().skip(1).skip_while(|e| e.kind() == K::WHITESPACE);
    let Some(NodeOrToken::Token(comment)) = inside.next().filter(|e| e.kind() == K::COMMENT) else { return false };
    let text = comment.text();
    text.strip_prefix("//")
        .or_else(|| text.strip_prefix("/*"))
        .is_some_and(|rest| rest.trim_start().to_ascii_uppercase().starts_with("SAFETY:"))
}

/// Where clippy's `block_parents_have_safety_comment` looks for a comment above, as far as it is on one line: the
/// statement that the block is a part of, if it is one of a `let`, an assignment, a `const`, a `static` or an expression
/// that doesn't branch.
fn statement_start(node: &SyntaxNode) -> Option<TextSize> {
    use SyntaxKind as K;
    // The outermost of the expressions that the block is in, and which it is when the parentheses are not counted.
    let mut top = node.clone();
    let mut kind = node.kind();
    loop {
        crate::work::step(1);
        let parent = top.parent()?;
        match parent.kind() {
            K::PAREN_EXPR => top = parent,
            K::ARG_LIST => {
                let call = parent.parent().filter(|c| matches!(c.kind(), K::CALL_EXPR | K::METHOD_CALL_EXPR))?;
                kind = call.kind();
                top = call;
            }
            K::RECORD_EXPR_FIELD_LIST => {
                let record = parent.parent()?;
                kind = record.kind();
                top = record;
            }
            K::LET_STMT | K::CONST | K::STATIC => return Some(head_start(&parent)),
            K::BIN_EXPR => {
                let binary = ast::BinExpr::cast(parent.clone())?;
                if let Some((operator, BinaryOp::Assignment { op: None })) = binary.op_details() {
                    let destructures = |e: Option<ast::Expr>| {
                        matches!(
                            e.and_then(super::peel_parens),
                            Some(
                                ast::Expr::TupleExpr(_)
                                    | ast::Expr::ArrayExpr(_)
                                    | ast::Expr::RecordExpr(_)
                                    | ast::Expr::UnderscoreExpr(_)
                                    | ast::Expr::CallExpr(_)
                            )
                        )
                    };
                    // `_ = f()` and `(a, b) = f()` are a block with a `let` in it, which is on the whole.
                    let in_right = binary.rhs().is_some_and(|r| r.syntax() == &top);
                    return Some(if in_right && destructures(binary.lhs()) { head_start(&parent) } else { operator.text_range().start() });
                }
                kind = K::BIN_EXPR;
                top = parent;
            }
            k if ast::Expr::can_cast(k) && k != K::MACRO_EXPR => {
                kind = k;
                top = parent;
            }
            _ => break,
        }
    }
    // What branches, as clippy says it, has its own places for a comment.
    if matches!(kind, K::IF_EXPR | K::MATCH_EXPR | K::LOOP_EXPR | K::WHILE_EXPR | K::TRY_EXPR | K::AWAIT_EXPR) {
        return None;
    }
    Some(head_start(&top))
}

/// The text of the file, and what the options say of it.
pub(in crate::syntax) struct Text {
    pub(in crate::syntax) root: SyntaxNode,
    pub(in crate::syntax) accept_attributes: bool,
}

impl Text {
    /// Is there a safety comment in the lines above the one that `at` is on, below `floor`?
    fn has_comment(&self, at: TextSize, floor: &Floor) -> bool {
        self.has_comment_above(line_start(&self.root, at), floor)
    }

    /// Is there a safety comment in the lines above the one that starts at `line`, below `floor`?
    pub(in crate::syntax) fn has_comment_above(&self, line: TextSize, floor: &Floor) -> bool {
        let floor = match floor {
            Floor::Found => return true,
            Floor::Never => return false,
            Floor::Start => None,
            Floor::At(floor) => Some(*floor),
        };
        // clippy's `body_line.line < unsafe_line.line`.
        Some(line) > floor && self.above(line, floor, Above::new(&self.root, line, floor))
    }

    /// clippy's `text_has_safety_comment` on `lines`, those above `end`, nearest first.
    fn above(&self, end: TextSize, floor: Option<TextSize>, lines: impl Iterator<Item = (TextSize, String)>) -> bool {
        let mut lines = lines.filter_map(|(start, text)| {
            let trimmed = text.trim_start();
            if trimmed.is_empty() || (self.accept_attributes && is_attribute(trimmed)) {
                return None;
            }
            Some((start + TextSize::of(text.as_str()) - TextSize::of(trimmed), trimmed.to_string()))
        });
        let Some((_, first)) = lines.next() else { return false };
        // A run of line comments.
        if first.starts_with("//") {
            let (mut line, mut in_codeblock) = (first, false);
            loop {
                // Not one in a code block of a doc comment: it isn't about this.
                if let Some(doc) = line.strip_prefix("///").or_else(|| line.strip_prefix("//!"))
                    && doc.trim_start().starts_with("```")
                {
                    in_codeblock = !in_codeblock;
                }
                if !in_codeblock && line.to_ascii_uppercase().contains("SAFETY:") {
                    return true;
                }
                match lines.next() {
                    Some((_, next)) if next.starts_with("//") => line = next,
                    _ => return false,
                }
            }
        }
        // A comment after code on the line, with nothing but space between its marker and `SAFETY:`.
        if let Some(start) = [first.find("//"), first.find("/*")].into_iter().flatten().min()
            && first[start + 2..].trim_start().get(..7).is_some_and(|s| s.eq_ignore_ascii_case("SAFETY:"))
        {
            return true;
        }
        // A block comment that starts a line and has nothing but space after it: clippy looks for the nearest line that
        // starts with `/*` and reads from there, which is this comment if it is the last thing above (nothing is read
        // that grows with the lines between).
        self.block_comment_last(end, floor)
    }

    /// Is the last thing before `end` a block comment that starts its line, with `SAFETY:` in it, after `floor`?
    fn block_comment_last(&self, end: TextSize, floor: Option<TextSize>) -> bool {
        let Some(mut token) = (end > TextSize::from(0)).then(|| token_at(&self.root, end - TextSize::of('\n'))).flatten() else {
            return false;
        };
        crate::work::step(1);
        if token.kind() == SyntaxKind::WHITESPACE {
            let Some(before) = token.prev_token() else { return false };
            token = before;
        }
        let text = token.text();
        let start = token.text_range().start();
        let starts_a_line =
            start == TextSize::from(0) || token.prev_token().is_some_and(|t| t.kind() == SyntaxKind::WHITESPACE && t.text().contains('\n'));
        // One that is a doc comment is of another kind.
        text.starts_with("/*") && Some(start) > floor && starts_a_line && text.to_ascii_uppercase().contains("SAFETY:")
    }
}

pub(in crate::syntax) fn is_attribute(text: &str) -> bool {
    (text.starts_with("#[") || text.starts_with("#![")) && text.trim_end().ends_with(']')
}

/// The token that the character at `at` is in. Each step down is a binary search, where rowan's `token_at_offset` looks at every child: a long block has many
/// statements that ask.
fn token_at(root: &SyntaxNode, at: TextSize) -> Option<SyntaxToken> {
    let mut node = root.clone();
    loop {
        match node.child_or_token_at_range(TextRange::at(at, 1.into()))? {
            NodeOrToken::Node(inner) => node = inner,
            NodeOrToken::Token(token) => return Some(token),
        }
    }
}

/// Where the line that `at` is on starts.
fn line_start(root: &SyntaxNode, at: TextSize) -> TextSize {
    let Some(mut token) = token_at(root, at) else { return at };
    let mut upto = usize::from(at - token.text_range().start());
    loop {
        if let Some(newline) = token.text()[..upto].rfind('\n') {
            return token.text_range().start() + TextSize::of(&token.text()[..=newline]);
        }
        match token.prev_token() {
            Some(before) => {
                upto = before.text().len();
                token = before;
            }
            None => return token.text_range().start(),
        }
    }
}

/// The lines above the one that starts at `end`, nearest first and each with where it starts, down to those that start
/// after `floor`, if there is one. Tokens are read as far as the lines asked for need.
struct Above {
    /// The token whose text is read next.
    token: Option<SyntaxToken>,
    /// How much of the first token is above `end`.
    first: Option<usize>,
    /// The text of the line that is being read, after the token's, and where the token starts.
    tail: String,
    queue: VecDeque<(TextSize, String)>,
    floor: Option<TextSize>,
    /// The line that starts at `end` is not one of them.
    skipped: bool,
    done: bool,
}

impl Above {
    fn new(root: &SyntaxNode, end: TextSize, floor: Option<TextSize>) -> Above {
        let token = (end > TextSize::from(0)).then(|| token_at(root, end - TextSize::of('\n'))).flatten();
        let first = token.as_ref().map(|t| usize::from(end - t.text_range().start()));
        Above { done: token.is_none(), token, first, tail: String::new(), queue: VecDeque::new(), floor, skipped: false }
    }

    fn push(&mut self, start: TextSize, mut text: String) {
        if !self.skipped {
            self.skipped = true;
            return;
        }
        if Some(start) <= self.floor {
            self.done = true;
            return;
        }
        if text.ends_with('\r') {
            text.pop();
        }
        self.queue.push_back((start, text));
    }

    fn read(&mut self) {
        crate::work::step(1);
        let Some(token) = self.token.take() else {
            // The first line of the file.
            self.done = true;
            let start = TextSize::from(0);
            let tail = std::mem::take(&mut self.tail);
            self.push(start, tail);
            return;
        };
        let start = token.text_range().start();
        let text = self.first.take().map_or(token.text(), |n| &token.text()[..n]);
        let mut parts = text.split('\n');
        let first = parts.next().unwrap_or_default();
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            self.tail.insert_str(0, first);
        } else {
            // Each line that the text ends, from the last: the one that this token ends is what `tail` was added to.
            let mut offset = TextSize::of(text);
            for (i, part) in rest.iter().enumerate().rev() {
                offset -= TextSize::of(*part);
                let line = if i == rest.len() - 1 { format!("{part}{}", std::mem::take(&mut self.tail)) } else { (*part).to_string() };
                self.push(start + offset, line);
                offset -= TextSize::of('\n');
                if self.done {
                    return;
                }
            }
            self.tail = first.to_string();
        }
        self.token = token.prev_token();
    }
}

impl Iterator for Above {
    type Item = (TextSize, String);

    fn next(&mut self) -> Option<(TextSize, String)> {
        loop {
            if let Some(line) = self.queue.pop_front() {
                return Some(line);
            }
            if self.done {
                return None;
            }
            self.read();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::syntax::tests::places;
    use crate::{Config, Level, Lint, lint_source};

    fn found(text: &str) -> Vec<(u32, u32)> {
        places(Lint::UndocumentedUnsafeBlocks, text)
    }

    fn with(config: impl FnOnce(&mut Config), text: &str) -> Vec<(u32, u32)> {
        let mut c = Config::default();
        c.set(Lint::UndocumentedUnsafeBlocks, Level::Warn);
        config(&mut c);
        lint_source(text, &c).into_iter().filter(|f| f.lint == Lint::UndocumentedUnsafeBlocks).map(|f| (f.line, f.column)).collect()
    }

    #[test]
    fn a_block_with_no_comment_is_found_where_unsafe_is() {
        assert_eq!(found("fn f(p: *const u8) -> u8 {\n    unsafe { *p }\n}\n"), [(2, 5)]);
        assert_eq!(found("fn f(p: *const u8) -> u8 { unsafe { *p } }\n"), [(1, 28)]);
        assert_eq!(found("fn f(p: *const u8) -> u8 {\n    let a = 1;\n    let b = unsafe { *p };\n    b\n}\n"), [(3, 13)]);
        assert_eq!(found("fn f(p: *const u8) {\n    unsafe { g(); }\n    unsafe { g(); }\n}\n"), [(2, 5), (3, 5)]);
        assert_eq!(found("fn f(p: *const u8) {\n    unsafe { unsafe { g(); } }\n}\n"), [(2, 5), (2, 14)]);
        assert_eq!(found("fn f(p: *const u8) {\n    #[allow(unused)]\n    unsafe { g(); }\n}\n"), [(3, 5)]);
        assert_eq!(found("unsafe fn f(p: *const u8) {\n    unsafe { g(); }\n}\n"), [(2, 5)]);
    }

    #[test]
    fn a_safety_comment_above_is_enough_in_any_case_and_any_kind() {
        // What real clippy says of each (fixtures/blocks.rs.txt has more).
        let at = |above: &str| found(&format!("fn f() {{\n    {above}\n    unsafe {{ g(); }}\n}}\n"));
        for above in [
            "// SAFETY: a",
            "//SAFETY: a",
            "// Some text. SAFETY: a",
            "/// SAFETY: a",
            "//! SAFETY: a",
            "/* SAFETY: a */",
            "/*\n     * SAFETY: a\n     */",
            "// a\n    // SAFETY: a\n    // b",
            "/* SAFETY: a */ g();",
            "/* SAFETY: a */ // b",
        ] {
            assert_eq!(at(above), [], "{above}");
        }
        for above in [
            "// SAFETY a",
            "// a",
            "/* a */",
            "// SAFETY: a\n    g();",
            "/* SAFETY: a */\n    g();",
            "// SAFETY: a\n    /* b */",
            "/// ```\n    /// SAFETY: a\n    /// ```",
            "g(); // a SAFETY: a",
        ] {
            assert_eq!(at(above), [(3 + u32::try_from(above.matches('\n').count()).unwrap_or(0), 5)], "{above}");
        }
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    g();\n    unsafe { g(); }\n}\n"), [(4, 5)]);
        // Not on the line of the function, or before it.
        assert_eq!(found("// SAFETY: a\nfn f() {\n    unsafe { g(); }\n}\n"), [(3, 5)]);
        assert_eq!(found("fn f() { // SAFETY: a\n    unsafe { g(); }\n}\n"), [(2, 5)]);
        assert_eq!(found("// SAFETY: a\nfn f() { unsafe { g(); } }\n"), [(2, 10)]);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    ;unsafe { g(); }\n}\n"), []);
    }

    #[test]
    fn a_comment_inside_the_block_is_enough_if_it_is_the_first_thing() {
        assert_eq!(found("fn f() {\n    unsafe { // SAFETY: a\n        g();\n    }\n}\n"), []);
        assert_eq!(found("fn f() {\n    unsafe {\n        // safety: a\n        g();\n    }\n}\n"), []);
        assert_eq!(found("fn f() {\n    unsafe { /* SAFETY: a */ g(); }\n}\n"), []);
        assert_eq!(found("fn f() {\n    unsafe {\n        g();\n        // SAFETY: a\n    }\n}\n"), [(2, 5)]);
        assert_eq!(found("fn f() {\n    unsafe {\n        // a\n        // SAFETY: a\n        g();\n    }\n}\n"), [(2, 5)]);
        assert_eq!(found("fn f() {\n    unsafe /* SAFETY: a */ { g(); }\n}\n"), [(2, 5)]);
        assert_eq!(found("fn f() {\n    unsafe {\n        /// SAFETY: a\n        g();\n    }\n}\n"), [(2, 5)]);
    }

    #[test]
    fn a_comment_above_the_statement_is_enough_if_the_option_says_so() {
        // On the line of the statement, the comment above is above the block's line too.
        let text = "fn f() -> u8 {\n    // SAFETY: a\n    let b = g(1, unsafe { h() });\n    b\n}\n";
        assert_eq!(found(text), []);
        assert_eq!(with(|c| c.accept_comment_above_statement = false, text), []);
        let text = "fn f() -> u8 {\n    // SAFETY: a\n    let b = g(1,\n        unsafe { h() });\n    b\n}\n";
        assert_eq!(found(text), []);
        assert_eq!(with(|c| c.accept_comment_above_statement = false, text), [(4, 9)]);
        for text in [
            "fn f() {\n    // SAFETY: a\n    let b = 1 + g(unsafe { h() });\n}\n",
            "fn f() {\n    // SAFETY: a\n    let b = vec![1, 2].iter().map(|x| unsafe { h(*x) }).count();\n}\n",
            "fn f() {\n    // SAFETY: a\n    x = unsafe { h() };\n}\n",
            "fn f() {\n    // SAFETY: a\n    let b = if c { unsafe { h() } } else { 1 };\n}\n",
            "fn f() {\n    // SAFETY: a\n    g(1, unsafe { h() });\n}\n",
            "fn f() {\n    // SAFETY: a\n    S { a: g(unsafe { h() }) }\n}\n",
            "fn f() {\n    // SAFETY: a\n    foo(\n        unsafe { h() },\n    );\n}\n",
            "// SAFETY: a\nstatic A: u8 = 1;\nstatic B: u8 = unsafe { h() };\n",
        ] {
            // The comment is above something else, or the statement doesn't start where it is.
            let _ = found(text);
        }
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    let b = if c { unsafe { h() } } else { 1 };\n}\n"), []);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    match unsafe { h() } {\n        _ => {}\n    }\n}\n"), []);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    unsafe { h() }?;\n}\n"), []);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    g(unsafe { h() })?;\n}\n"), []);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    let x = unsafe { h() }?;\n}\n"), []);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    g(1,\n      unsafe { h() });\n}\n"), []);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    let a = [\n        unsafe { h() },\n    ];\n}\n"), []);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    let a = S {\n        a: g(unsafe { h() }),\n    };\n}\n"), [(4, 14)]);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    *p\n        = unsafe { h() };\n}\n"), [(4, 11)]);
    }

    #[test]
    fn attributes_between_are_skipped_if_the_option_says_so() {
        let text = "fn f() {\n    // SAFETY: a\n    #[allow(unused)]\n    unsafe { g(); }\n}\n";
        assert_eq!(found(text), []);
        assert_eq!(with(|c| c.accept_comment_above_attributes = false, text), [(4, 5)]);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    #[allow(unused)]\n    #[allow(unused)]\n    unsafe { g(); }\n}\n"), []);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    #[allow(\n        unused\n    )]\n    unsafe { g(); }\n}\n"), [(6, 5)]);
        let text = "fn f() {\n    /* SAFETY: a */\n    #[allow(unused)]\n    unsafe { g(); }\n}\n";
        assert_eq!(found(text), []);
        assert_eq!(with(|c| c.accept_comment_above_attributes = false, text), [(4, 5)]);
    }

    #[test]
    fn a_const_or_a_static_looks_from_the_item_before() {
        assert_eq!(found("fn g() {}\n// SAFETY: a\nstatic A: u8 = unsafe { h() };\n"), []);
        assert_eq!(found("fn g() {}\nstatic A: u8 = unsafe { h() };\n"), [(2, 16)]);
        assert_eq!(found("fn g() {}\n// SAFETY: a\n\nconst A: u8 = unsafe {\n    h()\n};\n"), []);
        assert_eq!(found("mod m {\n    // SAFETY: a\n    const A: u8 = unsafe { h() };\n}\n"), []);
        assert_eq!(found("mod m {\n    const A: u8 = unsafe { h() };\n}\n"), [(2, 19)]);
        assert_eq!(found("mod m {\n    fn g() {}\n    // SAFETY: a\n    const A: u8 = unsafe { h() };\n}\n"), []);
        assert_eq!(
            found("struct S;\nimpl S {\n    // SAFETY: a\n    const A: u8 = unsafe { h() };\n    const B: u8 = unsafe { h() };\n}\n"),
            [(5, 19)]
        );
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    const A: u8 = unsafe { h() };\n}\n"), []);
    }

    #[test]
    fn an_unsafe_impl_needs_a_comment_too() {
        assert_eq!(found("struct S;\nunsafe impl Send for S {}\n"), [(2, 1)]);
        assert_eq!(found("struct S;\n// SAFETY: a\nunsafe impl Send for S {}\n"), []);
        assert_eq!(found("struct S;\n/// SAFETY: a\nunsafe impl Send for S {}\n"), []);
        assert_eq!(found("struct S;\n// SAFETY: a\n#[cfg(all())]\nunsafe impl Send for S {}\n"), []);
        assert_eq!(found("struct S;\nimpl Send for S {}\n"), []);
        assert_eq!(found("struct S;\nunsafe impl S {}\n"), []);
        assert_eq!(found("struct S;\nstruct T; unsafe impl Send for S {}\n"), [(2, 11)]);
        assert_eq!(found("mod m {\n    struct S;\n    unsafe impl Send for S {}\n}\n"), [(3, 5)]);
        assert_eq!(found("mod m {\n    // SAFETY: a\n    unsafe impl Send for S {}\n}\n"), []);
        assert_eq!(found("mod m {\n    /* SAFETY: a */ unsafe impl Send for S {}\n}\n"), [(2, 21)]);
        assert_eq!(found("fn f() {\n    // SAFETY: a\n    unsafe impl Send for S {}\n}\n"), []);
        assert_eq!(found("fn f() {\n    unsafe impl Send for S {}\n}\n"), [(2, 5)]);
        assert_eq!(found("struct S; unsafe impl Send for S {}\n"), [(1, 11)]);
        assert_eq!(found("struct S;\n// a\nunsafe impl Send for S {}\n"), [(3, 1)]);
        assert_eq!(found("struct S; // SAFETY: a\nunsafe impl Send for S {}\n"), [(2, 1)]);
    }

    // The answers in the next three are clippy 1.100.1's (2027-01-01).

    #[test]
    fn a_const_right_in_a_root_looks_from_the_first_token_of_the_file() {
        let at = |above: &str| found(&format!("{above}const A: u8 = unsafe {{ h() }};\n")).len();
        for above in [
            "#![allow(unused)]\n// SAFETY: a\n",
            "#![allow(unused)]\n/// SAFETY: a\n",
            "//! A.\n//! SAFETY: a\n",
            // On the line of the item before, above it or after it.
            "#![allow(unused)]\nfn g() {} // SAFETY: a\n",
            "#![allow(unused)]\n// SAFETY: a\nfn g() {} ",
        ] {
            assert_eq!(at(above), 0, "{above}");
        }
        for above in [
            "",
            "#![allow(unused)]\n",
            "// SAFETY: a\n",
            "\n\n// SAFETY: a\n",
            "#!/bin/a\n// SAFETY: a\n",
            "/// SAFETY: a\n",
            "//! SAFETY: a\n",
            "// SAFETY: a\n#[allow(unused)]\n",
            "fn g() {} // SAFETY: a\n",
        ] {
            assert_eq!(at(above), 1, "{above}");
        }
    }

    #[test]
    fn the_first_unsafe_impl_of_a_root_looks_from_the_first_line_unless_clippy_toml_is_empty() {
        let first = |toml: Option<&str>, above: &str| {
            let text = format!("{above}unsafe impl Send for S {{}}\nstruct S;\n");
            with(|c| toml.into_iter().for_each(|toml| c.apply_clippy_toml(toml).expect("a valid file")), &text).len()
        };
        for (above, want) in [("", 1), ("// a\n", 1), ("// SAFETY: a\n", 0), ("//! SAFETY: a\n", 0), ("// SAFETY: a\n/* b */\n", 1)] {
            assert_eq!([None, Some("# a\n"), Some("\n")].map(|toml| first(toml, above)), [want; 3], "{above}");
            assert_eq!([Some(""), Some("\u{feff}")].map(|toml| first(toml, above)), [0; 2], "{above}");
        }
        // What no build here has is not before it.
        for (above, want) in [("fn f() {}\n", 1), ("#[cfg(test)]\nfn f() {}\n", 1), ("#[cfg(any())]\nfn f() {}\n", 0), ("m!();\n", 1)] {
            assert_eq!([first(None, above), first(Some(""), above)], [1, want], "{above}");
        }
    }

    #[test]
    fn a_file_that_a_mod_loads_has_no_finding_on_its_first_item() {
        use crate::{Cache, Memory, lint_files};
        let text = "unsafe impl Send for S {}\nstruct S;\nfn g() {} // SAFETY: a\nconst A: u8 = unsafe { h() };\n";
        let first = "const A: u8 = unsafe { h() };\nconst B: u8 = unsafe { h() };\n";
        let root = format!("#![warn(clippy::undocumented_unsafe_blocks)]\n{text}mod m;\nmod n;\n");
        let files = [("Cargo.toml", "[package]\nname = \"x\"\n"), ("src/lib.rs", &root), ("src/m.rs", text), ("src/n.rs", first)];
        let files = Memory::new(files.map(|(path, text)| (path.into(), text.into())));
        let run = lint_files(&files, &Config::with_every_preview(), &mut Cache::default(), 1);
        let of = |file: &str| {
            let found = run.findings.iter().filter(|(path, f)| path.ends_with(file) && f.lint == Lint::UndocumentedUnsafeBlocks);
            found.map(|(_, f)| f.line).collect::<Vec<_>>()
        };
        assert_eq!(["lib.rs", "m.rs", "n.rs"].map(of), [vec![2], vec![4], vec![2]]);
    }

    #[test]
    fn a_level_applies() {
        assert_eq!(found("#[allow(clippy::undocumented_unsafe_blocks)]\nfn f() { unsafe { g(); } }\n"), []);
        assert_eq!(found("fn f() {\n    #[allow(clippy::restriction)]\n    unsafe { g(); }\n}\n"), []);
        assert_eq!(found("struct S;\n#[allow(clippy::undocumented_unsafe_blocks)]\nunsafe impl Send for S {}\n"), []);
    }

    #[test]
    fn the_steps_are_the_text_above() {
        // A long function of blocks that each have a comment is read a line each.
        let body = "    // SAFETY: a\n    unsafe { g(); }\n".repeat(200);
        assert_eq!(found(&format!("fn f() {{\n{body}}}\n")), []);
    }
}
