//! Where rustc says that an expression is which a macro makes: a port of what `Span::to` (`rustc_span/src/lib.rs`) and the parser
//! (`interpolated_or_expr_span` and its callers in `rustc_parse/src/parser/expr.rs`) of 1.100.1 make of the spans of its tokens.
//!
//! A token of the definition is there. One of the arguments is where it is written, and rustc knows the `$name` that it came by, and
//! takes that when it joins it with something of the definition. So `$x % 1` starts at `$x`, and `$x.$f % 1` at `$f` for a
//! `$f:ident` and at the `%` for two `:tt`s. rust-analyzer doesn't keep the `$name`: it is read off the definition, between the
//! tokens around it that the definition wrote.

use ra_ap_hir_expand::{HirFileId, MacroCallId, resolve_span};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, ast};
use ra_ap_vfs::FileId;

/// A file and a place in it.
pub(crate) type At = (FileId, TextRange);

/// How a macro takes an argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// `tt`: the token as it is.
    Token,
    /// `ident` and `lifetime`: a token that stands where the `$name` does.
    Name,
    /// The others: tokens in delimiters that aren't seen, which stand where the `$name` does.
    Group,
}

/// The `$name` that a token of the arguments came by.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Variable {
    Of {
        kind: Kind,
        at: TextRange,
        is_path: bool,
    },
    /// A `$($name)*` of single tokens: rustc doesn't keep the name of those.
    Untold,
    /// This can't tell which.
    Unknown,
}

/// A rustc `Span`: of the definition, or of the arguments.
#[derive(Clone, Copy, Debug)]
enum Span {
    Definition(TextRange),
    /// With the place of the `$name` that is all of it.
    Argument(TextRange, Option<TextRange>),
}

impl Span {
    /// `Span::to`.
    fn to(self, end: Span) -> Span {
        let (from, to) = match (self, end) {
            (Span::Argument(a, of), Span::Argument(b, _)) => return Span::Argument(a.cover(b), of.filter(|_| a == b)),
            (Span::Definition(a), Span::Definition(b)) => (Some(a), Some(b)),
            (Span::Definition(a), Span::Argument(_, b)) => (Some(a), b),
            (Span::Argument(_, a), Span::Definition(b)) => (a, Some(b)),
        };
        // One that can't be where the other is leaves the definition's.
        let (from, to) = (from.or(to), to.or(from));
        from.zip(to).map_or(self, |(from, to)| Span::Definition(from.cover(to)))
    }
}

/// One macro call's expansion.
pub(super) struct Expansion<'a> {
    pub(super) db: &'a RootDatabase,
    pub(super) call: MacroCallId,
}

/// The tokens of `node` but spaces and comments.
pub(super) fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + use<> {
    node.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia())
}

fn solid(token: &SyntaxToken, step: fn(&SyntaxToken) -> Option<SyntaxToken>) -> impl Iterator<Item = SyntaxToken> + use<> {
    std::iter::successors(step(token), step).filter(|t| !t.kind().is_trivia())
}

impl Expansion<'_> {
    /// Where `token` is written.
    pub(super) fn written(&self, token: &SyntaxToken) -> At {
        let range = resolve_span(self.db, self.call.expansion_span_map(self.db).span_at(token.text_range().start()));
        (range.file_id.file_id(self.db), range.range)
    }

    /// The macro whose definition wrote `token`: none for what a file has.
    fn writer(&self, token: &SyntaxToken) -> Option<MacroCallId> {
        self.call.expansion_span_map(self.db).span_at(token.text_range().start()).ctx.outer_expn(self.db).map(MacroCallId::from)
    }

    /// Whether the definition wrote `token`, and not the arguments.
    pub(super) fn is_by_definition(&self, token: &SyntaxToken) -> bool {
        self.writer(token) == Some(self.call) && !self.is_put_around(token)
    }

    /// Whether `token` is a parenthesis that nobody wrote: rust-analyzer puts them around the `x + 1` of a `$name:expr`, and says that
    /// they are where the definition has the name.
    fn is_put_around(&self, token: &SyntaxToken) -> bool {
        matches!(token.kind(), SyntaxKind::L_PAREN | SyntaxKind::R_PAREN)
            && self.writer(token) == Some(self.call)
            && self.in_definition(token, false).is_some_and(|t| t.kind() != token.kind())
    }

    /// The tokens of `node` that somebody wrote.
    fn written_tokens(&self, node: &SyntaxNode) -> Vec<SyntaxToken> {
        tokens(node).filter(|t| !self.is_put_around(t)).collect()
    }

    /// Where all of the tokens of `node` are written, if that is one place.
    pub(super) fn written_whole(&self, node: &SyntaxNode) -> Option<At> {
        let all = self.written_tokens(node);
        let (first, last) = (all.first()?, all.last()?);
        let writer = self.writer(first);
        let ((file, from), (other, to)) = (self.written(first), self.written(last));
        let is_one = file == other && from.start() <= to.end() && all.iter().all(|t| self.writer(t) == writer);
        is_one.then(|| (file, from.cover(to)))
    }

    /// Where rustc says that the expression `node` is, and whether the definition has it. None when this can't tell.
    pub(super) fn place(&self, node: &SyntaxNode) -> Option<(At, bool)> {
        if !tokens(node).any(|t| self.is_by_definition(&t)) {
            // All from the arguments. A `$name` or two may be all that the definition has of it.
            let variables: Vec<_> = tokens(node).map(|t| self.variable(&t)).collect();
            let is_one = variables.windows(2).all(|v| v[0] == v[1]) || variables.contains(&Variable::Unknown);
            if is_one {
                return Some((self.written_whole(node)?, false));
            }
        }
        match self.span(node)? {
            Span::Definition(range) => {
                let of = self.definition_file(node)?;
                Some(((of, range), true))
            }
            Span::Argument(..) => Some((self.written_whole(node)?, false)),
        }
    }

    /// Whether the type `ty` in `<$t>::f()` is a `$t:ty`, or something else that has another place than the definition.
    pub(super) fn is_type_argument(&self, ty: &SyntaxNode) -> bool {
        let is_path = |t| matches!(self.variable(&t), Variable::Of { is_path: true, .. });
        !tokens(ty).any(|t| self.is_by_definition(&t) || is_path(t))
    }

    /// The file of the definition.
    fn definition_file(&self, node: &SyntaxNode) -> Option<FileId> {
        let root = node.ancestors().last()?;
        let made = tokens(&root).find(|t| self.is_by_definition(t));
        match made {
            Some(token) => Some(self.written(&token).0),
            None => Some(self.arm()?.1),
        }
    }

    /// The span of a token, as the parser has it: that of one in a `$name:expr` is the `$name`'s.
    fn token(&self, token: &SyntaxToken) -> Option<Span> {
        let (_, range) = self.written(token);
        if self.is_by_definition(token) {
            return Some(Span::Definition(range));
        }
        match self.variable(token) {
            Variable::Of { kind: Kind::Token, at, .. } => Some(Span::Argument(range, Some(at))),
            Variable::Of { at, .. } => Some(Span::Definition(at)),
            Variable::Untold => Some(Span::Argument(range, None)),
            Variable::Unknown => None,
        }
    }

    /// `interpolated_or_expr_span`: an expression that ends in a `$name` starts what goes on from it there.
    fn interpolated(&self, node: &SyntaxNode) -> Option<Span> {
        let last = tokens(node).last()?;
        if !self.is_by_definition(&last)
            && let Variable::Of { kind: Kind::Name | Kind::Group, at, .. } = self.variable(&last)
        {
            return Some(Span::Definition(at));
        }
        self.span(node)
    }

    fn span(&self, node: &SyntaxNode) -> Option<Span> {
        let (first, last) = (tokens(node).next()?, tokens(node).last()?);
        if !self.is_by_definition(&first)
            && let of @ Variable::Of { kind: Kind::Group, at, .. } = self.variable(&first)
            && tokens(node).all(|t| !self.is_by_definition(&t) && self.variable(&t) == of)
        {
            let all = self.written_tokens(node);
            return Some(Span::Argument(self.written(all.first()?).1.cover(self.written(all.last()?).1), Some(at)));
        }
        let ends = || match (self.token(&first)?, self.token(&last)?) {
            // A `( .. )` that is a `$name:tt` is one token tree.
            (Span::Argument(a, of), Span::Argument(b, other)) if of == other && first.kind() == SyntaxKind::L_PAREN => {
                Some(Span::Argument(a.cover(b), of))
            }
            (first, last) => Some(first.to(last)),
        };
        let from = |base: Option<ast::Expr>, end: &SyntaxToken| Some(self.interpolated(base?.syntax())?.to(self.token(end)?));
        // `mk_expr_sp`.
        let operator = |left: Option<ast::Expr>, operator: Option<SyntaxToken>, right: &SyntaxNode| {
            Some(self.interpolated(left?.syntax())?.to(self.token(&operator?)?).to(self.span(right)?))
        };
        match ast::Expr::cast(node.clone()) {
            Some(ast::Expr::BinExpr(e)) => operator(e.lhs(), e.op_token(), e.rhs()?.syntax()),
            Some(ast::Expr::CastExpr(e)) => operator(e.expr(), e.as_token(), e.ty()?.syntax()),
            Some(ast::Expr::PrefixExpr(e)) => Some(self.token(&first)?.to(self.interpolated(e.expr()?.syntax())?)),
            Some(ast::Expr::RefExpr(e)) => Some(self.token(&first)?.to(self.interpolated(e.expr()?.syntax())?)),
            Some(ast::Expr::FieldExpr(e)) => from(e.expr(), &last),
            Some(ast::Expr::MethodCallExpr(e)) => from(e.receiver(), &last),
            Some(ast::Expr::CallExpr(e)) => from(e.expr(), &last),
            Some(ast::Expr::IndexExpr(e)) => from(e.base(), &last),
            Some(ast::Expr::TryExpr(e)) => from(e.expr(), &last),
            Some(ast::Expr::AwaitExpr(e)) => from(e.expr(), &last),
            _ => ends(),
        }
    }

    /// The token of the definition that `token` is a copy of, or the last of them: a `==` is two there.
    fn in_definition(&self, token: &SyntaxToken, last: bool) -> Option<SyntaxToken> {
        let range = resolve_span(self.db, self.call.expansion_span_map(self.db).span_at(token.text_range().start()));
        let mut at = HirFileId::from(range.file_id).parse_or_expand(self.db).token_at_offset(range.range.start()).right_biased()?;
        let end = at.text_range().start() + token.text_range().len();
        while last && at.text_range().end() < end {
            at = at.next_token()?;
        }
        Some(at)
    }

    /// What the arm that made this has between its delimiters, and its file, when the definition is written in one.
    fn arm(&self) -> Option<(SyntaxNode, FileId)> {
        let ra_ap_hir_expand::MacroDefKind::Declarative(id, _) = self.call.loc(self.db).def.kind else { return None };
        let node = id.to_node(self.db);
        let file = id.file_id.file_id()?.file_id(self.db);
        let arm = self.call.expansion_span_map(self.db).matched_arm?;
        let ast::Macro::MacroRules(rules) = node else { return None };
        let arms = rules.token_tree()?.syntax().children().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE);
        Some((arms.skip(1).step_by(2).nth(usize::try_from(arm).ok()?)?, file))
    }

    /// The `$name` that `token`, one of the arguments', came by.
    fn variable(&self, token: &SyntaxToken) -> Variable {
        self.find_variable(token).unwrap_or(Variable::Unknown)
    }

    fn find_variable(&self, token: &SyntaxToken) -> Option<Variable> {
        // The tokens of the arguments around it, up to those that the definition wrote.
        let run = |step| {
            let mut run = Vec::new();
            let end = solid(token, step).find(|t| {
                let is_end = self.is_by_definition(t);
                if !is_end {
                    run.push(t.clone());
                }
                is_end
            });
            (run, end)
        };
        let (mut before, start) = run(SyntaxToken::prev_token);
        let (after, end) = run(SyntaxToken::next_token);
        before.reverse();
        let index = before.len();
        let all: Vec<SyntaxToken> = before.into_iter().chain([token.clone()]).chain(after).collect();
        let (start, end) = match (&start, &end) {
            (Some(start), Some(end)) => (self.in_definition(start, true)?, self.in_definition(end, false)?),
            (Some(start), None) => {
                let start = self.in_definition(start, true)?;
                let body = arm_around(&start)?;
                (start, body.last_token()?)
            }
            (None, Some(end)) => {
                let end = self.in_definition(end, false)?;
                (arm_around(&end)?.first_token()?, end)
            }
            (None, None) => {
                let body = self.arm()?.0;
                (body.first_token()?, body.last_token()?)
            }
        };
        let until = |from: &SyntaxToken| solid(from, SyntaxToken::next_token).take_while(|t| *t != end).collect::<Vec<_>>();
        let between = if start.text_range().start() < end.text_range().start() {
            until(&start)
        } else {
            // Another round of a `$( .. ),*`: what is before `end` in it is there again.
            let is_repetition = |tree: &SyntaxNode| {
                tree.kind() == SyntaxKind::TOKEN_TREE
                    && tree
                        .first_token()
                        .and_then(|t| solid(&t, SyntaxToken::prev_token).next())
                        .is_some_and(|t| t.kind() == SyntaxKind::DOLLAR)
            };
            until(&end.parent_ancestors().find(is_repetition)?.first_token()?)
        };
        let names = names_of(&between)?;
        if let [name] = names.as_slice() {
            return Some(name.0.clone());
        }
        // Each is one token tree but one, at most: those before and after that one are counted from the ends.
        let trees = trees_of(&all);
        let (tree, count) = (*trees.get(index)?, trees.last()? + 1);
        let long: Vec<usize> = (0..names.len()).filter(|&i| names[i].1).collect();
        let at = match long.as_slice() {
            // Each has a token tree, but for a `$($name)*`.
            _ if names.len() == count && names.iter().all(|(name, _)| matches!(name, Variable::Of { .. })) => tree,
            [long] if tree < *long => tree,
            [long] if tree + names.len() > count + long => (tree + names.len()).checked_sub(count)?,
            [long] => *long,
            _ => return None,
        };
        Some(names.get(at)?.0.clone())
    }
}

/// The variables among `tokens`, which are all that is between two others in an arm's body, and whether each may stand for more than
/// one token tree. None when there is something else.
fn names_of(tokens: &[SyntaxToken]) -> Option<Vec<(Variable, bool)>> {
    use SyntaxKind as K;
    let is_end = |t: Option<&SyntaxToken>| t.is_some_and(|t| matches!(t.kind(), K::STAR | K::PLUS | K::QUESTION));
    let mut out = Vec::new();
    // What a separator that the first token is after leaves of its `$( .. ),*`.
    let mut at = usize::from(is_end(tokens.first()));
    while let Some(token) = tokens.get(at) {
        let next = tokens.get(at + 1);
        match (token.kind(), next.map(SyntaxToken::kind)) {
            (K::DOLLAR, Some(K::L_PAREN)) => {
                if let [dollar, name, close, end, ..] = tokens.get(at + 2..)?
                    && dollar.kind() == K::DOLLAR
                    && close.kind() == K::R_PAREN
                    && is_end(Some(end))
                {
                    // `$($name)*`: one place for them all, and rustc keeps none.
                    let is_token = matches!(variable_of(dollar, name)?, Variable::Of { kind: Kind::Token, .. });
                    out.push((if is_token { Variable::Untold } else { Variable::Unknown }, true));
                    at += 6;
                } else {
                    at += 2;
                }
            }
            (K::DOLLAR, Some(_)) => {
                let name = variable_of(token, next?)?;
                let is_long = matches!(name, Variable::Of { kind: Kind::Group, .. });
                out.push((name, is_long));
                at += 2;
            }
            (K::R_PAREN, _) if is_end(next) => at += 2,
            (K::R_PAREN, None) => at += 1,
            (K::R_PAREN, _) if is_end(tokens.get(at + 2)) => at += 3,
            _ => return None,
        }
    }
    Some(out)
}

/// Which token tree of `tokens` each of them is in, from 0.
fn trees_of(tokens: &[SyntaxToken]) -> Vec<usize> {
    use SyntaxKind as K;
    let (mut depth, mut tree) = (0usize, 0);
    let mut out = Vec::new();
    for token in tokens {
        if matches!(token.kind(), K::R_PAREN | K::R_BRACK | K::R_CURLY) {
            depth = depth.saturating_sub(1);
        }
        out.push(tree);
        if matches!(token.kind(), K::L_PAREN | K::L_BRACK | K::L_CURLY) {
            depth += 1;
        }
        if depth == 0 {
            tree += 1;
        }
    }
    out
}

/// The `{ .. }` of the arm of a `macro_rules!` that `token` is in.
fn arm_around(token: &SyntaxToken) -> Option<SyntaxNode> {
    let trees: Vec<SyntaxNode> = token.parent_ancestors().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE).collect();
    // The outermost is of all the arms, unless a macro writes this one: then it is further in.
    trees.into_iter().rev().find(|tree| {
        let arrow: Vec<SyntaxKind> =
            tree.first_token().iter().flat_map(|t| solid(t, SyntaxToken::prev_token).take(2)).map(|t| t.kind()).collect();
        matches!(arrow.as_slice(), [SyntaxKind::FAT_ARROW, _] | [SyntaxKind::R_ANGLE, SyntaxKind::EQ]) && has_variables(tree)
    })
}

/// Whether the matcher before the arm's body `body` is there.
fn has_variables(body: &SyntaxNode) -> bool {
    body.prev_sibling().is_some_and(|matcher| matcher.kind() == SyntaxKind::TOKEN_TREE)
}

/// What `$name` in an arm is, by the arm's matcher.
fn variable_of(dollar: &SyntaxToken, name: &SyntaxToken) -> Option<Variable> {
    let matcher = arm_around(dollar)?.prev_sibling()?;
    let all: Vec<SyntaxToken> = tokens(&matcher).collect();
    let kind = all.windows(4).find_map(|w| {
        (w[0].kind() == SyntaxKind::DOLLAR && w[1].text() == name.text() && w[2].kind() == SyntaxKind::COLON)
            .then(|| w[3].text().to_owned())
    })?;
    let is_path = kind == "path";
    let kind = match kind.as_str() {
        "tt" => Kind::Token,
        "ident" | "lifetime" => Kind::Name,
        _ => Kind::Group,
    };
    Some(Variable::Of { kind, at: dollar.text_range().cover(name.text_range()), is_path })
}
