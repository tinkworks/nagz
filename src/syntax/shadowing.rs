//! `shadow_reuse`, `shadow_same` and `shadow_unrelated` of clippy's `restriction` group: a binding with the name of one around it.
//!
//! Ported from `shadow.rs` of clippy's source at its `rust-1.100.0` tag. The body of each function, constant and static is walked once, in the
//! order that its names come into scope, with the closures and the `async` blocks in it: they are of the same body to clippy. A `const` block and
//! an item in the body have names of their own. Which of the three a binding is depends on the value that it takes apart: whether that is the
//! binding around it (`let a = &a`), names it (`let a = f(a)`) or neither. A value may name it after the pattern (`f(|a| a, a)`), so what is found is
//! judged when the body is read.

use super::arguments::{self, CALL_AT, OwnMacros};
use super::bindings::names_a_constant;
use super::constructs::is_checked;
use super::impls::built_in;
use super::restrictions::may_leave_out;
use super::scan::{Demand, wanted};
use super::{Place, Sink, bare, leading};
use crate::source::own_attrs;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs, HasLoopBody, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use std::collections::{HashMap, HashSet};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::ShadowReuse, Lint::ShadowSame, Lint::ShadowUnrelated];

const ANY: Demand = Demand::of(LINTS);

/// The kinds of node that [`check`] is for: those with a body.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::CONST | SyntaxKind::FN | SyntaxKind::STATIC)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    // A place in a macro's arguments is one of another tree, which the walk below follows by itself.
    if outside.is_some() || !ANY.is_there() {
        return;
    }
    if !may_bind_twice(node) {
        return;
    }
    let (params, body) = match node.kind() {
        SyntaxKind::FN => {
            let Some(function) = ast::Fn::cast(node.clone()) else { return };
            (function.param_list(), function.body().map(ast::Expr::BlockExpr))
        }
        SyntaxKind::CONST => (None, ast::Const::cast(node.clone()).and_then(|c| c.body())),
        SyntaxKind::STATIC => (None, ast::Static::cast(node.clone()).and_then(|s| s.body())),
        _ => return,
    };
    let Some(body) = body else { return };
    // Two bindings of which one is there with `cfg(test)` and the other without it are in no build together: each build is walked by itself, the
    // second only where something in the body is in one of them alone.
    let mut said = Vec::new();
    // Which of the two are left out, by the `cfg`s on `node` and around it. They are asked only where the two differ.
    let mut left_out = [false; 2];
    for test in [false, true] {
        if left_out[usize::from(test)] {
            continue;
        }
        let mut walk =
            Walk { config, own, test, differs: false, call: None, moved: 0, depth: 0, names: Names::default(), found: Vec::new() };
        for param in params.iter().flat_map(ast::ParamList::params) {
            if walk.is_there(param.syntax())
                && let Some(pat) = param.pat()
            {
                walk.bind(&pat, None);
            }
        }
        walk.visit(body.syntax());
        let (differs, names, found) = (walk.differs, std::mem::take(&mut walk.names), std::mem::take(&mut walk.found));
        if differs && !test {
            // What is in neither has both walked: `--check-cfg-off` asks for it.
            left_out = Some(built_in(node, config).map(|b| b == Some(false))).filter(|out| out.contains(&false)).unwrap_or_default();
            if left_out[0] {
                continue;
            }
        }
        let mut bindings = names.bindings;
        for binding in &mut bindings {
            binding.uses.sort_unstable();
            binding.maybe.sort_unstable();
        }
        for shadow in found {
            let Some((lint, message)) = shadow.judge(&bindings[shadow.shadowed]) else { continue };
            if wanted(lint) && !said.contains(&(lint, shadow.at)) && is_checked(&shadow.node, config, None) {
                sink(lint, &shadow.node, shadow.at, message.into());
                if differs {
                    said.push((lint, shadow.at));
                }
            }
        }
        if !differs {
            return;
        }
    }
}

/// May two bindings in `node` have one name? In most functions none do, and those aren't walked: the green tree says so without a node made. It may say yes for
/// nothing.
fn may_bind_twice(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let green = node.green();
    let mut bound = HashSet::new();
    // The names in the arguments of macros, and whether something there may bind one.
    let (mut given, mut binds) = (Vec::new(), false);
    // The children to look among, by whether they are of a pattern that is a name and whether they are in a macro's arguments.
    let mut lists = vec![(green.children(), false, false)];
    while let Some((children, is_name, in_macro)) = lists.last_mut() {
        let (is_name, in_macro) = (*is_name, *in_macro);
        match children.next() {
            Some(NodeOrToken::Node(n)) => {
                let kind = K::from(n.kind().0);
                let is_name = kind == K::IDENT_PAT || (is_name && kind == K::NAME);
                lists.push((n.children(), is_name, in_macro || kind == K::TOKEN_TREE));
            }
            Some(NodeOrToken::Token(token)) => match K::from(token.kind().0) {
                K::IDENT if in_macro => given.push(bare(token.text())),
                K::IDENT if is_name && !bound.insert(bare(token.text())) => return true,
                K::IDENT => binds |= token.text().ends_with("matches"),
                K::FAT_ARROW | K::FOR_KW | K::LET_KW | K::PIPE => binds |= in_macro,
                _ => {}
            },
            None => _ = lists.pop(),
        }
    }
    binds && given.into_iter().any(|name| !bound.insert(name))
}

/// A place in the file. In the arguments of a macro the tree is another one, so a place there is moved by a number that may be negative.
type At = i64;

/// A binding, and where it is used.
#[derive(Default)]
struct Binding {
    uses: Vec<At>,
    /// Where the arguments of a macro that isn't std's have its name, which the macro may drop.
    maybe: Vec<At>,
}

/// How many of the sorted `places` are in `range`.
fn count(places: &[At], (from, to): (At, At)) -> usize {
    places.partition_point(|p| *p < to).saturating_sub(places.partition_point(|p| *p < from))
}

/// The bindings of a body, and which are in scope.
#[derive(Default)]
struct Names {
    bindings: Vec<Binding>,
    /// Those in scope of each name, the innermost last.
    of: HashMap<String, Vec<usize>>,
    /// The names in the order that they came into scope.
    order: Vec<String>,
}

/// The value that a pattern takes apart.
#[derive(Clone)]
struct Value {
    /// The value, but for that of a closure's parameter: that is the call that the closure is given to.
    expr: Option<ast::Expr>,
    range: (At, At),
    /// The closure in the call: what is in it isn't looked at.
    except: Option<(At, At)>,
}

/// A binding that has the name of one around it.
struct Shadow {
    /// The node whose attributes set the level: the pattern, or the call whose arguments have it.
    node: SyntaxNode,
    at: TextSize,
    /// The binding as written, with its `mut` and what is after an `@`.
    text: String,
    shadowed: usize,
    value: Option<Value>,
    /// Nothing but references is around the binding in its pattern, or in the field that has it.
    whole: bool,
    /// How far the places of the value's nodes are from those in the file.
    moved: At,
}

impl Shadow {
    /// Which lint it is a finding of, and what that says. `None` where a macro that isn't std's decides it.
    fn judge(&self, shadowed: &Binding) -> Option<(Lint, String)> {
        let unrelated = || Some((Lint::ShadowUnrelated, format!("`{}` shadows a previous, unrelated binding", self.text)));
        let Some(value) = &self.value else { return unrelated() };
        if let Some(expr) = value.expr.as_ref().filter(|_| self.whole)
            && let Some(path) = peeled(expr.clone())
            && shadowed.uses.binary_search(&(at(path.syntax().text_range().start()) + self.moved)).is_ok()
        {
            return Some((Lint::ShadowSame, format!("`{}` is shadowed by itself in `{}`", self.text, expr.syntax().text())));
        }
        let count = |places: &[At]| count(places, value.range) - value.except.map_or(0, |closure| count(places, closure));
        if count(&shadowed.uses) > 0 {
            // `let a = m!(a)` may be `let a = a`, but only where the macro's arguments are all there is.
            return Some((Lint::ShadowReuse, format!("`{}` is shadowed", self.text)));
        }
        if count(&shadowed.maybe) > 0 { None } else { unrelated() }
    }
}

fn at(place: TextSize) -> At {
    At::from(u32::from(place))
}

/// The name that `expr` is, in any parentheses, blocks of nothing else, references and `*`s.
fn peeled(mut expr: ast::Expr) -> Option<ast::PathExpr> {
    loop {
        expr = match expr {
            ast::Expr::ParenExpr(p) => p.expr()?,
            ast::Expr::RefExpr(r) => r.expr()?,
            ast::Expr::PrefixExpr(p) if p.op_kind() == Some(ast::UnaryOp::Deref) => p.expr()?,
            ast::Expr::BlockExpr(b)
                if matches!(b.modifier(), None | Some(ast::BlockModifier::Label(_) | ast::BlockModifier::Unsafe(_))) =>
            {
                let list = b.stmt_list()?;
                if list.statements().next().is_some() {
                    return None;
                }
                list.tail_expr()?
            }
            ast::Expr::PathExpr(p) => return Some(p),
            _ => return None,
        }
    }
}

/// How deep the arguments of one macro's call may be in those of another: each level is parsed again.
const DEEPEST: usize = 8;

struct Walk<'a, 'o> {
    config: &'a Config,
    own: &'a OwnMacros<'o>,
    /// The build that is walked has `cfg(test)`.
    test: bool,
    /// The other build has something that this one hasn't, or the other way round.
    differs: bool,
    /// The call in the file whose arguments are walked.
    call: Option<SyntaxNode>,
    /// How far a place in the tree that is walked is from its place in the file.
    moved: At,
    depth: usize,
    names: Names,
    found: Vec<Shadow>,
}

impl Walk<'_, '_> {
    fn range(&self, node: &SyntaxNode) -> (At, At) {
        let range = node.text_range();
        (at(range.start()) + self.moved, at(range.end()) + self.moved)
    }

    fn value(&self, expr: &ast::Expr) -> Value {
        Value { expr: Some(expr.clone()), range: self.range(expr.syntax()), except: None }
    }

    /// Does the build that is walked have `node`, as far as its own `cfg`s say? What isn't known to be there isn't looked at.
    fn is_there(&mut self, node: &SyntaxNode) -> bool {
        // Nearly none has an attribute: the green tree says so without a node made.
        if leading(node).next().is_none() {
            return true;
        }
        let cfgs: Vec<String> = own_attrs(node).filter(|a| may_leave_out(a)).collect();
        if cfgs.is_empty() {
            return true;
        }
        let has = |test: bool| cfgs.iter().all(|a| self.config.keeps(a, test) == Some(true));
        let (here, there) = (has(self.test), has(!self.test));
        self.differs |= here != there;
        here
    }

    /// Run `f`, and forget the names that it brings into scope.
    fn scoped(&mut self, f: impl FnOnce(&mut Self)) {
        let before = self.names.order.len();
        f(self);
        self.forget(before);
    }

    /// Forget the names that came into scope after the first `before`.
    fn forget(&mut self, before: usize) {
        for name in self.names.order.split_off(before) {
            if let Some(same) = self.names.of.get_mut(&name) {
                same.pop();
            }
        }
    }

    fn walk(&mut self, node: &SyntaxNode) {
        for child in counted(node.children()) {
            self.visit(&child);
        }
    }

    fn visit_expr(&mut self, expr: Option<ast::Expr>) {
        if let Some(expr) = expr {
            self.visit(expr.syntax());
        }
    }

    /// This recurses for each level that code nests, and a debug build keeps room in it for what every arm has: so an arm with much of its own has a
    /// function (`crate::nesting` says how much of the stack a level may take).
    fn visit(&mut self, node: &SyntaxNode) {
        use SyntaxKind as K;
        let kind = node.kind();
        if kind == K::MACRO_CALL {
            self.macro_call(node);
            return;
        }
        // A type has no names of the body's; one in its lengths is of a body of its own.
        if matches!(kind, K::ATTR | K::GENERIC_ARG_LIST)
            || ast::Item::can_cast(kind)
            || ast::Pat::can_cast(kind)
            || ast::Type::can_cast(kind)
        {
            return;
        }
        if !self.is_there(node) {
            return;
        }
        match kind {
            K::PATH_EXPR => self.mention(node),
            K::LET_STMT => self.local(node),
            K::LET_EXPR => self.let_expr(node),
            K::BLOCK_EXPR => {
                if ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.const_token().is_some()) {
                    self.apart(|this| this.walk(node));
                } else {
                    self.scoped(|this| this.walk(node));
                }
            }
            K::IF_EXPR => self.if_expr(node),
            K::WHILE_EXPR | K::MATCH_GUARD => self.scoped_unless_a_guard(node),
            K::FOR_EXPR => self.for_expr(node),
            K::MATCH_EXPR => self.match_expr(node),
            K::CLOSURE_EXPR => self.closure(node),
            K::ARRAY_EXPR => self.array(node),
            _ => self.walk(node),
        }
    }

    fn let_expr(&mut self, node: &SyntaxNode) {
        let Some(e) = ast::LetExpr::cast(node.clone()) else { return };
        self.visit_expr(e.expr());
        if let (Some(pat), Some(expr)) = (e.pat(), e.expr()) {
            let value = self.value(&expr);
            self.bind(&pat, Some(&value));
        }
    }

    fn if_expr(&mut self, node: &SyntaxNode) {
        let Some(e) = ast::IfExpr::cast(node.clone()) else { return };
        self.scoped(|this| {
            this.visit_expr(e.condition());
            this.visit_expr(e.then_branch().map(ast::Expr::BlockExpr));
        });
        match e.else_branch() {
            Some(ast::ElseBranch::Block(b)) => self.visit(b.syntax()),
            Some(ast::ElseBranch::IfExpr(i)) => self.visit(i.syntax()),
            None => {}
        }
    }

    fn for_expr(&mut self, node: &SyntaxNode) {
        let Some(e) = ast::ForExpr::cast(node.clone()) else { return };
        self.visit_expr(e.iterable());
        self.scoped(|this| {
            if let Some(pat) = e.pat() {
                // What it takes apart is what `next` gave.
                this.bind(&pat, None);
            }
            this.visit_expr(e.loop_body().map(ast::Expr::BlockExpr));
        });
    }

    fn match_expr(&mut self, node: &SyntaxNode) {
        let Some(e) = ast::MatchExpr::cast(node.clone()) else { return };
        self.visit_expr(e.expr());
        let value = e.expr().map(|e| self.value(&e));
        for arm in e.match_arm_list().into_iter().flat_map(|l| l.arms()) {
            if !self.is_there(arm.syntax()) {
                continue;
            }
            self.scoped(|this| {
                if let Some(pat) = arm.pat() {
                    this.bind(&pat, value.as_ref());
                }
                if let Some(guard) = arm.guard() {
                    this.visit(guard.syntax());
                }
                this.visit_expr(arm.expr());
            });
        }
    }

    fn array(&mut self, node: &SyntaxNode) {
        let Some(e) = ast::ArrayExpr::cast(node.clone()) else { return };
        if let ast::ArrayExprKind::Repeat { initializer, repeat } = e.kind() {
            self.visit_expr(initializer);
            self.apart(|this| this.visit_expr(repeat));
        } else {
            self.walk(node);
        }
    }

    /// The names that a guard brings in are its arm's.
    fn scoped_unless_a_guard(&mut self, node: &SyntaxNode) {
        if node.kind() == SyntaxKind::MATCH_GUARD {
            self.walk(node);
        } else {
            self.scoped(|this| this.walk(node));
        }
    }

    /// Run `f` on a body of its own, which sees none of the names around it.
    fn apart(&mut self, f: impl FnOnce(&mut Self)) {
        let (of, order) = (std::mem::take(&mut self.names.of), std::mem::take(&mut self.names.order));
        f(self);
        (self.names.of, self.names.order) = (of, order);
    }

    fn local(&mut self, node: &SyntaxNode) {
        let Some(stmt) = ast::LetStmt::cast(node.clone()) else { return };
        self.visit_expr(stmt.initializer());
        if let Some(block) = stmt.let_else().and_then(|e| e.block_expr()) {
            self.visit(block.syntax());
        }
        if let Some(pat) = stmt.pat() {
            let value = stmt.initializer().map(|e| self.value(&e));
            self.bind(&pat, value.as_ref());
        }
    }

    fn closure(&mut self, node: &SyntaxNode) {
        let Some(closure) = ast::ClosureExpr::cast(node.clone()) else { return };
        let value = self.given_to(node);
        let before = self.names.order.len();
        for pat in closure.param_list().into_iter().flat_map(|l| l.params()).filter_map(|p| p.pat()) {
            self.bind(&pat, value.as_ref());
        }
        self.visit_expr(closure.body());
        self.forget(before);
    }

    /// The call that `closure` is an argument, the receiver or the function of.
    fn given_to(&self, closure: &SyntaxNode) -> Option<Value> {
        let around = closure.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR)?;
        let call = if around.kind() == SyntaxKind::ARG_LIST { around.parent()? } else { around };
        // The arguments of a macro are in a call that no file has.
        let is_made = self.call.is_some() && call.text_range().start() == TextSize::from(CALL_AT) && call.kind() == SyntaxKind::CALL_EXPR;
        let is_call = matches!(call.kind(), SyntaxKind::CALL_EXPR | SyntaxKind::METHOD_CALL_EXPR);
        (is_call && !is_made).then(|| Value { expr: None, range: self.range(&call), except: Some(self.range(closure)) })
    }

    /// `node`, a path that is a value, may name a binding.
    fn mention(&mut self, node: &SyntaxNode) {
        let Some(path) = ast::PathExpr::cast(node.clone()).and_then(|p| p.path()).filter(|p| p.qualifier().is_none()) else { return };
        let Some(name) = path.segment().filter(|s| s.generic_arg_list().is_none()).and_then(|s| s.name_ref()) else { return };
        let place = at(node.text_range().start()) + self.moved;
        self.mentioned(bare(name.text()), place, true);
    }

    fn mentioned(&mut self, name: &str, place: At, surely: bool) {
        if let Some(&binding) = self.names.of.get(name).and_then(|same| same.last()) {
            let binding = &mut self.names.bindings[binding];
            if surely { &mut binding.uses } else { &mut binding.maybe }.push(place);
        }
    }

    /// The names that `pat` binds, which takes `value` apart: each comes into scope, and is a finding when one of its name was there.
    fn bind(&mut self, pat: &ast::Pat, value: Option<&Value>) {
        // Each side of a `|` binds the same names, of which the first is the binding.
        let mut bound = Vec::new();
        self.pattern(pat, value, true, &mut bound);
        for name in bound {
            self.names.bindings.push(Binding::default());
            self.names.of.entry(name.clone()).or_default().push(self.names.bindings.len() - 1);
            self.names.order.push(name);
        }
    }

    fn pattern(&mut self, pat: &ast::Pat, value: Option<&Value>, whole: bool, bound: &mut Vec<String>) {
        match pat {
            ast::Pat::IdentPat(p) => {
                self.binding(p, value, whole, bound);
                if let Some(inner) = p.pat() {
                    self.pattern(&inner, value, false, bound);
                }
            }
            ast::Pat::MacroPat(_) | ast::Pat::ConstBlockPat(_) => {}
            ast::Pat::RecordPat(p) => {
                // clippy looks no further out than the field: what is in one is as a pattern of its own.
                for field in p.record_pat_field_list().into_iter().flat_map(|l| l.fields()) {
                    if self.is_there(field.syntax())
                        && let Some(inner) = field.pat()
                    {
                        self.pattern(&inner, value, true, bound);
                    }
                }
            }
            _ => {
                let whole = whole && matches!(pat, ast::Pat::OrPat(_) | ast::Pat::ParenPat(_) | ast::Pat::RefPat(_));
                for inner in counted(pat.syntax().children()).filter_map(ast::Pat::cast) {
                    self.pattern(&inner, value, whole, bound);
                }
            }
        }
    }

    fn binding(&mut self, pat: &ast::IdentPat, value: Option<&Value>, whole: bool, bound: &mut Vec<String>) {
        let Some(name) = pat.name().filter(|_| is_binding(pat, self.call.as_ref())) else { return };
        let text = bare(name.text()).to_string();
        if bound.contains(&text) {
            return;
        }
        if let Some(&shadowed) = self.names.of.get(&text).and_then(|same| same.last())
            && let Ok(start) = u32::try_from(at(name.syntax().text_range().start()) + self.moved)
        {
            self.found.push(Shadow {
                node: self.call.clone().unwrap_or_else(|| pat.syntax().clone()),
                at: start.into(),
                text: pat.syntax().text().to_string(),
                shadowed,
                value: value.cloned(),
                whole,
                moved: self.moved,
            });
        }
        bound.push(text);
    }

    /// What a macro makes of its arguments: those of std's are walked as what they are, and any name in those of another may be used.
    fn macro_call(&mut self, node: &SyntaxNode) {
        let Some(call) = ast::MacroCall::cast(node.clone()) else { return };
        if self.depth < DEEPEST
            && let Some((values, moved)) = arguments::values_and_shift(&call, self.own)
        {
            let place = at(node.text_range().start()) + self.moved;
            for name in &values.captured {
                self.mentioned(bare(name), place, true);
            }
            let before = (self.call.clone(), self.moved);
            self.call.get_or_insert_with(|| node.clone());
            self.moved += moved;
            self.depth += 1;
            for value in values.nodes {
                self.visit_argument(&value);
            }
            self.depth -= 1;
            (self.call, self.moved) = before;
            return;
        }
        let Some(tree) = call.token_tree() else { return };
        for token in counted(tree.syntax().descendants_with_tokens()).filter_map(NodeOrToken::into_token) {
            let place = at(token.text_range().start()) + self.moved;
            match token.kind() {
                SyntaxKind::IDENT => self.mentioned(bare(token.text()), place, false),
                SyntaxKind::STRING if token.text().contains('{') => {
                    for name in arguments::names_in_format(token.text()) {
                        self.mentioned(bare(&name), place, false);
                    }
                }
                _ => {}
            }
        }
    }

    /// An argument, or the function that the arguments of `vec!` and `matches!` are put in.
    fn visit_argument(&mut self, node: &SyntaxNode) {
        if node.kind() == SyntaxKind::SOURCE_FILE {
            let body = node.children().find_map(ast::Fn::cast).and_then(|f| f.body());
            self.visit_expr(body.map(ast::Expr::BlockExpr));
        } else {
            self.visit(node);
        }
    }
}

/// Does `pat` bind a name, and is it no constant or unit struct? `call` is the macro's call whose arguments have it. A name with a capital is taken
/// for one of another file's.
pub(super) fn is_binding(pat: &ast::IdentPat, call: Option<&SyntaxNode>) -> bool {
    if pat.ref_token().is_some() || pat.mut_token().is_some() || pat.at_token().is_some() {
        return true;
    }
    let Some(name) = pat.name() else { return false };
    let name = bare(name.text());
    !name.starts_with(char::is_uppercase) && !names_a_constant(call.unwrap_or(pat.syntax()), name)
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) const GAP: &str = "a pattern in the arguments of a macro that isn't std's, or that a macro writes; one whose value has the name of the binding around it in such \
     arguments alone, which the macro may drop or use; a binding with a capital letter and no `mut`, `ref` or `@`, which is taken for a constant, and a \
     constant of another file with a small one, which is taken for a binding; a body in a type or an enum's discriminant; code under a `cfg` that nagz \
     can't tell to be on here, which is left out";

#[cfg(test)]
mod tests {
    use super::super::tests::{found as found_in, places};
    use crate::Lint;

    // The answers in these tests are clippy 1.100.1's (2026-12-26).

    /// What each of the three finds in the body `text` of a function with the parameter `a`, by its column there.
    fn found(text: &str) -> Vec<(u32, &'static str)> {
        let mut out = Vec::new();
        for (lint, name) in [(Lint::ShadowReuse, "reuse"), (Lint::ShadowSame, "same"), (Lint::ShadowUnrelated, "unrelated")] {
            out.extend(places(lint, &format!("fn f(a: A) {{\n{text}\n}}")).into_iter().map(|(_, column)| (column, name)));
        }
        out.sort_unstable();
        out
    }

    #[test]
    fn the_value_says_which_it_is() {
        for value in ["a", "&a", "*a", "&mut *a", "(a)", "{ a }", "unsafe { a }", "'l: { a }"] {
            assert_eq!(found(&format!("let a = {value};")), [(5, "same")], "{value}");
        }
        for value in ["a + 1", "g(a)", "a.b", "S { a }", "{ let b = a; b }", "|| a", "async { a }", "loop { break a; }", "[0, a]", "-a"] {
            assert_eq!(found(&format!("let a = {value};")), [(5, "reuse")], "{value}");
        }
        for value in ["1", "b.a", "S { a: 1 }", "a::b()", "{ fn g(a: u8) { a; } 1 }", "b.a()"] {
            assert_eq!(found(&format!("let a = {value};")), [(5, "unrelated")], "{value}");
        }
        assert_eq!(found("let a;"), [(5, "unrelated")]);
        // The `a` in it is another one.
        assert_eq!(found("let a = { let a = 5; a };"), [(5, "unrelated"), (15, "unrelated")]);
    }

    #[test]
    fn only_a_binding_that_is_the_whole_pattern_is_the_same() {
        assert_eq!(found("let mut a = a;"), [(9, "same")]);
        assert_eq!(found("let &a = a;"), [(6, "same")]);
        assert_eq!(found("let (a, _) = a;"), [(6, "reuse")]);
        assert_eq!(found("let S { a, .. } = a;"), [(9, "same")]);
        assert_eq!(found("let S { b: (a, _) } = a;"), [(13, "reuse")]);
        assert_eq!(found("let S { b: ref a } = b;"), [(16, "unrelated")]);
        let messages = |lint, text: &str| found_in(lint, text).into_iter().map(|(_, _, message)| message).collect::<Vec<_>>();
        assert_eq!(messages(Lint::ShadowSame, "fn f(a: A) { let ref mut a = (a); }"), ["`ref mut a` is shadowed by itself in `(a)`"]);
        assert_eq!(messages(Lint::ShadowReuse, "fn f(a: A) { let a @ _ = -a; }"), ["`a @ _` is shadowed"]);
        assert_eq!(messages(Lint::ShadowUnrelated, "fn f(a: A) { let a = 1; }"), ["`a` shadows a previous, unrelated binding"]);
    }

    #[test]
    fn a_name_is_around_as_far_as_its_scope() {
        assert_eq!(found("{ let b = 1; } let b = 2;"), []);
        assert_eq!(found("if let Some(b) = c { let d = 1; } else { let b = 1; let d = 2; }"), []);
        assert_eq!(found("match c { Some(b) if b > 1 => {} Ok(b) | Err(b) => {} }"), []);
        assert_eq!(found("match a { Some(a) if a > 1 => { let a = 1; } _ => {} }"), [(16, "reuse"), (37, "unrelated")]);
        assert_eq!(found("if let Some(a) = a && let Some(a) = a {}"), [(13, "reuse"), (32, "reuse")]);
        assert_eq!(found("while let Some(a) = a {}"), [(16, "reuse")]);
        assert_eq!(found("let Some(a) = a else { let a = 1; return };"), [(10, "reuse"), (28, "unrelated")]);
        assert_eq!(found("for a in a {}"), [(5, "unrelated")]);
        assert_eq!(found("fn g(a: u8) {} const A: u8 = { let a = 1; a }; const { let a = 1; }; [0; { let a = 1; 2 }];"), []);
    }

    #[test]
    fn a_closure_takes_what_its_call_is_given() {
        assert_eq!(found("a.map(|a| a);"), [(8, "reuse")]);
        assert_eq!(found("g(|a| a, a);"), [(4, "reuse")]);
        assert_eq!(found("b.map_or(1, (|a| a));"), [(15, "unrelated")]);
        assert_eq!(found("let b = |a: u8| a; (|a| a)(1);"), [(10, "unrelated"), (22, "unrelated")]);
    }

    #[test]
    fn the_arguments_of_a_macro_of_std_s_are_read() {
        assert_eq!(found("let a = format!(\"{a:?}\");"), [(5, "reuse")]);
        assert_eq!(found("let a = format!(\"{}\", a);"), [(5, "reuse")]);
        assert_eq!(found("let a = format!(\"{{a}} a\");"), [(5, "unrelated")]);
        assert_eq!(found("let a = stringify!(a);"), [(5, "unrelated")]);
        assert_eq!(
            found("matches!(a, Some(a)); assert!({ let a = 1; true }); vec![{ let a = a; a }];"),
            [(18, "reuse"), (37, "unrelated"), (64, "same")]
        );
        assert_eq!(found("dbg!(format!(\"{}\", { let a = 1; a }));"), [(26, "unrelated")]);
        // Another's may do anything with them.
        assert_eq!(found("let a = m!(a);"), []);
        assert_eq!(found("let a = m!(\"{a}\");"), []);
        assert_eq!(found("let a = m!(b);"), [(5, "unrelated")]);
        assert_eq!(found("let a = m!(a) + a;"), [(5, "reuse")]);
    }

    /// #331: a binding that is there with `cfg(test)` alone and one that is there without it are in no build together.
    #[test]
    fn bindings_of_two_builds_shadow_nothing() {
        let off = if cfg!(windows) { "unix" } else { "windows" };
        let on = if cfg!(windows) { "windows" } else { "unix" };
        for (first, second) in [
            ("test".to_string(), "not(test)".to_string()),
            (format!("any(test, {off})"), format!("not(any(test, {off}))")),
            (format!("all({on}, test)"), format!("all({on}, not(test))")),
        ] {
            for (first, second) in [(&first, &second), (&second, &first)] {
                assert_eq!(found(&format!("#[cfg({first})]\nlet b = 1;\n#[cfg({second})]\nlet b = 2;\nb")), [], "{first}, {second}");
                // Each is in a build with what has no `cfg`, and that is said once.
                let both = format!("let b = 0;\n#[cfg({first})]\nlet b = 1;\n#[cfg({second})]\n   let b = b;\nlet c = 0; let c = 1;");
                assert_eq!(found(&both), [(5, "unrelated"), (8, "same"), (16, "unrelated")], "{first}, {second}");
                // What follows shadows one of them in each build.
                assert_eq!(
                    found(&format!("#[cfg({first})]\nlet b = 1;\n#[cfg({second})]\nlet b = 2;\n  let b = 3;")),
                    [(7, "unrelated")],
                    "{first}, {second}"
                );
            }
        }
        // #333: nor do those of a build that hasn't the function, which a `cfg` on it or around it says.
        for (around, other) in [("test", "not(test)"), ("not(test)", "test")] {
            let bound = format!("#[cfg({other})]\nlet b = 1;\nlet b = 2;\nb");
            for text in [
                format!("#[cfg({around})]\nfn f() -> u8 {{\n{bound}\n}}"),
                format!("#[cfg({around})]\nmod m {{\nfn f() -> u8 {{\n{bound}\n}}\n}}"),
                format!("#![cfg({around})]\nfn f() -> u8 {{\n{bound}\n}}"),
                format!("#[cfg({around})]\nconst C: u8 = {{\n{bound}\n}};"),
            ] {
                assert_eq!(places(Lint::ShadowUnrelated, &text), [], "{text}");
            }
            // The build that has the function is still walked, and so are both where neither has it, for `--check-cfg-off`.
            let two = format!("#[cfg({around})]\nlet b = 1;\nlet b = 2;\nb");
            assert_eq!(places(Lint::ShadowUnrelated, &format!("#[cfg({around})]\nfn f() -> u8 {{\n{two}\n}}")), [(5, 5)], "{around}");
            assert_eq!(places(Lint::ShadowUnrelated, &format!("#[cfg({off})]\nfn f() -> u8 {{\n{two}\n}}")), [(5, 5)], "{around}");
        }
    }

    #[test]
    fn what_a_build_has_not_is_left_out() {
        assert_eq!(found("#[cfg(any())] let a = 1; #[cfg(windows)] let b = 1; #[cfg(not(windows))] let b = 1;"), []);
        assert_eq!(found("#[allow(clippy::shadow_unrelated)] let a = 1;"), []);
        assert_eq!(
            places(Lint::ShadowUnrelated, "const b: u8 = 1;\nfn f(a: u8) { match a { b => {} _ => {} } let c = 1; let C = 1; }"),
            []
        );
        assert_eq!(places(Lint::ShadowUnrelated, "static S: u8 = { let a = 1; let a = 2; a };"), [(1, 33)]);
        assert_eq!(places(Lint::ShadowReuse, "trait T { fn f(&self, a: u8) { let a = a + 1; } fn g(a: u8); }"), [(1, 36)]);
    }
}
