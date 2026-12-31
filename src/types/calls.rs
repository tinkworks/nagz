//! The lints on what a macro makes that look at calls: `explicit_write`, `manual_c_str_literals`, `useless_concat` and the six on the format
//! string of `print!` and `write!`.
//!
//! Clippy has `explicit_write` and `useless_concat` wherever the code is written, a macro's definition too. The others it has only
//! where rustc says that the call is in a file: all of it is from a macro's arguments, and for `print!` and `write!` what is right around it too.

use super::made::{Of, Seen, is_core, is_std};
use super::spans::{At, Expansion, expression, tokens};
use crate::Lint;
use crate::syntax::{C_STR_LITERALS, CONCAT, FROM_BYTES, FROM_PTR, MANUALLY, is_nul_terminated, is_useless_as, printed};
use ra_ap_hir_def::hir::{Expr, ExprId, Literal};
use ra_ap_hir_def::signatures::{FunctionSignature, StructSignature};
use ra_ap_hir_def::{CallableDefId, HasModule};
use ra_ap_hir_expand::builtin::EagerExpander;
use ra_ap_hir_expand::{InFile, MacroDefId, MacroDefKind};
use ra_ap_hir_ty::next_solver::TyKind;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::SourceDatabase;
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, Edition, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};
use ra_ap_vfs::FileId;
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashMap;

/// The lints on the format string of `print!`, `write!` and their kin.
const PRINTED: &[Lint] = &[
    Lint::PrintLiteral,
    Lint::PrintWithNewline,
    Lint::PrintlnEmptyString,
    Lint::WriteLiteral,
    Lint::WriteWithNewline,
    Lint::WritelnEmptyString,
];

/// Whether a definition can write nothing of `lint`: clippy has only what is in arguments.
pub(super) fn is_of_arguments(lint: Lint) -> bool {
    PRINTED.contains(&lint) || lint == Lint::ManualCStrLiterals
}

/// Whether `text` may have something of `lints`, by a word of it.
pub(super) fn has_a_word(text: &str, lints: &[Lint]) -> bool {
    let has = |lint| lints.contains(&lint);
    (has(Lint::ExplicitWrite) && text.contains("unwrap"))
        || (has(Lint::ManualCStrLiterals) && ["as_ptr", "from_bytes_with_nul"].iter().any(|name| text.contains(name)))
        || (has(Lint::UselessConcat) && text.contains("concat"))
        // A `use` may give `println` any name, but not its format string.
        || (lints.iter().any(|l| PRINTED.contains(l)) && text.contains('!') && text.contains('"'))
}

/// The lints that `token`, a name in a macro's arguments, may be a part of a finding of.
pub(super) fn lints_of(token: &SyntaxToken) -> Vec<Lint> {
    let next = |t: &SyntaxToken| std::iter::successors(t.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
    let previous = |t: &SyntaxToken| std::iter::successors(t.prev_token(), SyntaxToken::prev_token).find(|t| !t.kind().is_trivia());
    let tree_of = |t: SyntaxToken| t.parent().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE && n.first_token().as_ref() == Some(&t));
    let after = |t: &SyntaxToken| next(t).and_then(tree_of);
    let is_unwrapped = |tree: &SyntaxNode| {
        let dot = tree.last_token().and_then(|t| next(&t)).filter(|t| t.kind() == SyntaxKind::DOT);
        dot.and_then(|t| next(&t)).is_some_and(|t| t.text() == "unwrap")
    };
    let name = token.text();
    match name {
        "print" | "println" | "eprint" | "eprintln" | "write" | "writeln" | "concat" => {
            let Some(tree) = next(token).filter(|t| t.kind() == SyntaxKind::BANG).and_then(|t| after(&t)) else { return Vec::new() };
            let end = tree.text_range().end();
            let all = std::iter::successors(Some(token.clone()), SyntaxToken::next_token).take_while(|t| t.text_range().start() < end);
            let text = all.map(|t| t.text().to_owned()).collect::<String>();
            if name == "concat" {
                return Vec::from_iter(is_useless_text(&text).then_some(Lint::UselessConcat));
            }
            printed(&text, name, 2024).into_iter().map(|(lint, ..)| lint).collect()
        }
        "stdout" | "stderr" => {
            let Some(call) = after(token).filter(|tree| tokens(tree).count() == 2) else { return Vec::new() };
            let method = call.last_token().and_then(|t| next(&t)).filter(|t| t.kind() == SyntaxKind::DOT).and_then(|t| next(&t));
            let by_method = method.filter(|t| t.text() == "write_fmt").and_then(|t| after(&t));
            let bang = token.parent().and_then(|n| n.first_token()).and_then(|t| previous(&t)).filter(|t| t.kind() == SyntaxKind::BANG);
            let is_write = bang.and_then(|t| previous(&t)).is_some_and(|t| matches!(t.text(), "write" | "writeln"));
            let write = by_method.or_else(|| token.parent().filter(|_| is_write));
            Vec::from_iter(write.is_some_and(|tree| is_unwrapped(&tree)).then_some(Lint::ExplicitWrite))
        }
        "as_ptr" => {
            let literal = previous(token).filter(|t| t.kind() == SyntaxKind::DOT).and_then(|t| previous(&t));
            Vec::from_iter(literal.is_some_and(|t| is_nul_terminated(t, false)).then_some(Lint::ManualCStrLiterals))
        }
        "from_bytes_with_nul" | "from_bytes_with_nul_unchecked" => {
            let argument = after(token).and_then(|tree| tree.first_token()).and_then(|t| next(&t));
            Vec::from_iter(argument.is_some_and(|t| is_nul_terminated(t, false)).then_some(Lint::ManualCStrLiterals))
        }
        _ => Vec::new(),
    }
}

/// Whether `name` is one that [`lints_of`] looks for.
pub(super) fn is_looked_for(name: &str) -> bool {
    matches!(
        name,
        "print"
            | "println"
            | "eprint"
            | "eprintln"
            | "write"
            | "writeln"
            | "concat"
            | "stdout"
            | "stderr"
            | "as_ptr"
            | "from_bytes_with_nul"
            | "from_bytes_with_nul_unchecked"
    )
}

/// Whether `text`, a call of `concat!`, is a useless one.
fn is_useless_text(text: &str) -> bool {
    let tree = crate::nesting::tree(&format!("fn f(){{{text};}}"));
    let call = tree.and_then(|tree| tree.syntax().descendants().find(|n| n.kind() == SyntaxKind::MACRO_CALL));
    call.is_some_and(|call| is_useless_as(&call, text))
}

/// Whether `text` has one comma, with a name and a `=` after it at most.
fn is_a_comma(text: &str) -> bool {
    use TokenKind as T;
    let mut commas = 0;
    let is_known = tokenize(text, FrontmatterAllowed::No).all(|token| match token.kind {
        T::LineComment { .. } | T::BlockComment { .. } | T::Whitespace => true,
        T::Comma => {
            commas += 1;
            commas == 1
        }
        T::Ident | T::Eq => commas == 1,
        _ => false,
    });
    is_known && commas == 1
}

/// The name that std's macro `def` has there, when it is one of std's.
pub(super) fn name_in_std(db: &RootDatabase, def: MacroDefId) -> Option<String> {
    if !is_core(db, def.krate) && !is_std(db, def.krate) {
        return None;
    }
    let (MacroDefKind::Declarative(id, _) | MacroDefKind::BuiltIn(id, _) | MacroDefKind::BuiltInEager(id, _)) = def.kind else {
        return None;
    };
    Some(id.to_node(db).name()?.text().to_owned())
}

/// The last name in the path of the macro call `call`.
fn name_of(call: &ast::MacroCall) -> Option<SyntaxToken> {
    call.path()?.segment()?.name_ref()?.syntax().first_token()
}

impl Of<'_> {
    /// What the lints of this file among `lints` find in the body, and in `read` where the names are that they looked at in macros' arguments.
    pub(super) fn calls(&self, lints: &[Lint], read: &mut Vec<(FileId, TextSize)>) -> Vec<Seen> {
        let mut out = Vec::new();
        let printing = lints.iter().any(|l| PRINTED.contains(l));
        if printing || lints.contains(&Lint::UselessConcat) {
            for (call, id) in self.map.expansions() {
                let Some(file) = call.file_id.macro_file() else { continue };
                let node = call.value.to_node(&call.file_id.parse_or_expand(self.db));
                let within = Expansion { db: self.db, spans: self.spans, call: file };
                // Whatever is made of it, it was looked at.
                read.extend(name_of(&node).filter(|t| is_looked_for(t.text())).map(|t| within.written(&t)).map(|(f, r)| (f, r.start())));
                let def = id.loc(self.db).def;
                if matches!(def.kind, MacroDefKind::BuiltInEager(_, EagerExpander::Concat)) {
                    out.extend(self.concat(&within, &node));
                } else if printing && let Some(name) = name_in_std(self.db, def) {
                    out.extend(self.printed(&within, &node, &name));
                }
            }
        }
        let parents = OnceCell::new();
        for (expr, of) in self.body.exprs() {
            match of {
                Expr::MethodCall { receiver, method_name, args, .. } if args.is_empty() => match method_name.as_str() {
                    "unwrap" if lints.contains(&Lint::ExplicitWrite) => out.extend(self.explicit_write(expr, *receiver)),
                    "as_ptr" if lints.contains(&Lint::ManualCStrLiterals) => out.extend(self.as_ptr(expr, *receiver, &parents)),
                    _ => {}
                },
                Expr::Call { callee, args } if lints.contains(&Lint::ManualCStrLiterals) && args.len() == 1 => {
                    out.extend(self.c_str(expr, *callee, args[0], &parents));
                }
                _ => {}
            }
        }
        out
    }

    /// The syntax of `expr`.
    fn node(&self, expr: ExprId) -> Option<InFile<SyntaxNode>> {
        let source = self.map.expr_syntax(expr).ok()?;
        Some(source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(self.db))))
    }

    /// Where rustc says that `node` is, in a file or in a definition.
    fn place(&self, node: &InFile<SyntaxNode>) -> Option<At> {
        expression(self.db, self.spans, node).map(|(at, _)| at)
    }

    /// Whether rustc has `node` in a file.
    fn is_given(&self, node: &InFile<SyntaxNode>) -> bool {
        node.file_id.macro_file().is_none_or(|call| Expansion { db: self.db, spans: self.spans, call }.is_given(&node.value))
    }

    /// The `concat!` that does nothing at `call`, which clippy reads as it is written.
    fn concat(&self, within: &Expansion<'_>, call: &ast::MacroCall) -> Option<Seen> {
        let call = call.syntax();
        // A pattern is no expression, and the template of an `asm!` is none after expansion.
        let of = call.parent().filter(|p| p.kind() == SyntaxKind::MACRO_EXPR)?;
        if of.parent().is_some_and(|p| p.kind() == SyntaxKind::ASM_EXPR) {
            return None;
        }
        let (file, range) = within.written_whole(call)?;
        let text = self.db.file_text(file).text(self.db).get(range.start().into()..range.end().into())?;
        // From the text and not from `call`: what a definition puts together has a `$` there, and is all in it for a `$name:ident`.
        let is_whole = || within.place(call).is_some_and(|(at, _)| at == (file, range));
        (is_useless_text(text) && is_whole()).then(|| seen(Lint::UselessConcat, within, call, (file, range), CONCAT.into()))
    }

    /// What is found of `call`, one of the macro that std has as `name`.
    fn printed(&self, within: &Expansion<'_>, call: &ast::MacroCall, name: &str) -> Vec<Seen> {
        let call = call.syntax();
        let Some((file, range)) = within.written_whole(call) else { return Vec::new() };
        let Some(text) = self.db.file_text(file).text(self.db).get(range.start().into()..range.end().into()) else { return Vec::new() };
        let year = year(self.def.krate(self.db).data(self.db).edition);
        // Of what a proc macro put at something else, only the empty strings are looked for: clippy reads the others where they are written.
        let found = if within.is_there(call, (file, range)) {
            printed(text, name, year)
        } else {
            let mut found = printed(&call.text().to_string(), name, year);
            found.retain(|(lint, ..)| matches!(lint, Lint::PrintlnEmptyString | Lint::WritelnEmptyString));
            found
        };
        if found.is_empty() || !within.is_given(call) || !self.is_given_around(within, call) {
            return Vec::new();
        }
        let at = |start| (file, TextRange::at(range.start() + start, TextSize::from(1)));
        found.into_iter().map(|(lint, start, message)| seen(lint, within, call, at(start), message)).collect()
    }

    /// Whether rustc has in a file what is around `call`: clippy's `first_node_in_macro` asks that of the node above it, past a statement.
    fn is_given_around(&self, within: &Expansion<'_>, call: &SyntaxNode) -> bool {
        use SyntaxKind as K;
        let is_no_node = |kind| {
            matches!(
                kind,
                K::MACRO_CALL
                    | K::MACRO_EXPR
                    | K::MACRO_STMTS
                    | K::MACRO_ITEMS
                    | K::PAREN_EXPR
                    | K::EXPR_STMT
                    | K::ARG_LIST
                    | K::FORMAT_ARGS_ARG
                    | K::MATCH_ARM_LIST
                    | K::RECORD_EXPR_FIELD_LIST
            )
        };
        let node = InFile::new(within.call.into(), call.clone());
        let around = node.as_ref().ancestors_with_macros(self.db).find(|n| !is_no_node(n.kind()));
        around.is_none_or(|n| match n.kind() {
            // Its `;` is a definition's around a `$s:stmt`.
            K::LET_STMT => n.file_id.macro_file().is_none_or(|call| {
                let first = tokens(&n.value).next();
                first.is_some_and(|t| Expansion { db: self.db, spans: self.spans, call }.writers(&t).is_empty())
            }),
            _ => self.is_given(&n),
        })
    }

    /// `write!(stdout(), ..).unwrap()` and `stderr().write_fmt(..).unwrap()`: `expr`, on `written`.
    fn explicit_write(&self, expr: ExprId, written: ExprId) -> Option<Seen> {
        let Expr::MethodCall { receiver, method_name, args, .. } = &self.body[written] else { return None };
        let Expr::Call { callee, args: none } = &self.body[*receiver] else { return None };
        if method_name.as_str() != "write_fmt" || args.len() != 1 || !none.is_empty() || !matches!(self.body[*callee], Expr::Path(_)) {
            return None;
        }
        if !self.has_format(args[0]) {
            return None;
        }
        let node = self.node(expr)?;
        let place = self.place(&node);
        let ty = self.infer(*callee).map(|infer| infer.expr_ty(*callee));
        let to = match ty.map(|ty| ty.inner().internee) {
            Some(TyKind::FnDef(of, _)) => match of.0 {
                CallableDefId::FunctionId(f) if is_std(self.db, f.krate(self.db)) => {
                    let is_stdio = f.module(self.db).name(self.db).is_some_and(|name| name.as_str() == "stdio");
                    let name = FunctionSignature::of(self.db, f).name.as_str().to_owned();
                    (is_stdio && matches!(name.as_str(), "stdout" | "stderr")).then_some(name)?
                }
                _ => return None,
            },
            _ if ty.is_none_or(super::bodies::is_unknown) => {
                return Some(Seen { lint: Lint::ExplicitWrite, expr: Some(expr), node, message: None, since: 0, place });
            }
            _ => return None,
        };
        let used = match self.writes_with(written) {
            Some(name) => format!("{name}!({to}(), ...)"),
            None => format!("{to}().write_fmt(...)"),
        };
        let message = Some(format!("use of `{used}.unwrap()`").into());
        Some(Seen { lint: Lint::ExplicitWrite, expr: Some(expr), node, message, since: 0, place })
    }

    /// The macro, `write` or `writeln`, that wrote the call `written` of `write_fmt`.
    fn writes_with(&self, written: ExprId) -> Option<&'static str> {
        let node = self.node(written)?;
        let call = node.file_id.macro_file()?;
        let name = ast::MethodCallExpr::cast(node.value)?.name_ref()?.syntax().first_token()?;
        let writers: Vec<_> = Expansion { db: self.db, spans: self.spans, call }
            .writers(&name)
            .into_iter()
            .filter_map(|def| name_in_std(self.db, def))
            .collect();
        ["writeln", "write"].into_iter().find(|name| writers.iter().any(|w| w == name))
    }

    /// Whether `expr` has a `format_args!` with a format string that this crate wrote: clippy doesn't find one that a macro of another crate
    /// writes, such as std's in a `writeln!(to)`.
    fn has_format(&self, expr: ExprId) -> bool {
        let mut todo = vec![expr];
        while let Some(expr) = todo.pop() {
            if matches!(self.body[expr], Expr::Closure { .. }) {
                continue;
            }
            if let Some(node) = self.node(expr)
                && let Some(call) = node.file_id.macro_file()
                && let Some(format) = ast::FormatArgsExpr::cast(node.value)
            {
                let within = Expansion { db: self.db, spans: self.spans, call };
                let first = format.template().and_then(|t| t.syntax().first_token());
                let mut by = first.into_iter().flat_map(|t| within.writers(&t));
                return !by.any(|def| def.krate != self.def.krate(self.db)) && self.is_put_together(&within, &format);
            }
            self.body.walk_child_exprs(expr, |child| todo.push(child));
        }
        false
    }

    /// Whether a comma alone is between the format string and each argument of `format` where they are written, but for a name: clippy's
    /// `has_span_from_proc_macro` takes the others for what a proc macro makes, such as a `$s` with an argument from the definition.
    fn is_put_together(&self, within: &Expansion<'_>, format: &ast::FormatArgsExpr) -> bool {
        let Some((template, first)) = format.template().and_then(|t| Some((t.clone(), tokens(t.syntax()).next()?))) else { return false };
        let parts = std::iter::once(template).chain(format.args().filter_map(|arg| arg.expr()));
        let Some(ends) = parts.map(|part| within.ends_beside(part.syntax(), &first)).collect::<Option<Vec<_>>>() else { return false };
        ends.windows(2).all(|pair| {
            let ((_, (file, end)), ((other, start), _)) = (pair[0], pair[1]);
            let text = self.db.file_text(file).text(self.db);
            file == other && text.get(end.end().into()..start.start().into()).is_some_and(is_a_comma)
        })
    }

    /// Where the string `expr` is, when it ends in a nul and rustc has it in a file.
    fn nul_terminated(&self, expr: ExprId, byte_string_only: bool) -> Option<InFile<SyntaxNode>> {
        if !matches!(self.body[expr], Expr::Literal(Literal::String(_) | Literal::ByteString(_))) {
            return None;
        }
        let node = self.node(expr)?;
        let token = ast::Literal::cast(node.value.clone())?.token();
        (is_nul_terminated(token, byte_string_only) && self.is_given(&node)).then_some(node)
    }

    /// `b"a\0".as_ptr()`: `expr`, on `string`. Clippy leaves it to the call of `CStr`'s function around it, if there is one.
    fn as_ptr(&self, expr: ExprId, string: ExprId, parents: &OnceCell<HashMap<ExprId, ExprId>>) -> Option<Seen> {
        let string = self.nul_terminated(string, false)?;
        if !self.has_c_strings() || !self.is_given(&self.node(expr)?) {
            return None;
        }
        let mut at = expr;
        let mut around = self.parent(at, parents);
        while let Some(parent) = around.filter(|parent| self.cast(*parent) == Some(at)) {
            at = parent;
            around = self.parent(at, parents);
        }
        if let Some(Expr::Call { callee, .. }) = around.map(|parent| &self.body[parent])
            && self.c_str_function(at, *callee).is_some()
        {
            return None;
        }
        let place = self.place(&string);
        Some(Seen {
            lint: Lint::ManualCStrLiterals,
            expr: Some(expr),
            node: string,
            message: Some(MANUALLY.into()),
            since: C_STR_LITERALS,
            place,
        })
    }

    /// `CStr::from_bytes_with_nul(b"a\0")` and its kin: `expr`, a call of `callee` with `argument`.
    fn c_str(&self, expr: ExprId, callee: ExprId, argument: ExprId, parents: &OnceCell<HashMap<ExprId, ExprId>>) -> Option<Seen> {
        let Expr::Path(path) = &self.body[callee] else { return None };
        let name = path.segments().last()?.name.as_str().to_owned();
        let from_ptr = match name.as_str() {
            "from_bytes_with_nul" | "from_bytes_with_nul_unchecked" => false,
            "from_ptr" => true,
            _ => return None,
        };
        let string = if from_ptr {
            let mut at = argument;
            while let Some(inner) = self.cast(at) {
                at = inner;
            }
            match &self.body[at] {
                Expr::MethodCall { receiver, method_name, args, .. } if args.is_empty() && method_name.as_str() == "as_ptr" => *receiver,
                _ => return None,
            }
        } else {
            argument
        };
        self.nul_terminated(string, from_ptr)?;
        let node = self.node(expr)?;
        if !self.has_c_strings() || !self.is_given(&node) {
            return None;
        }
        self.c_str_function(expr, callee)?;
        // Where the error is handled by `unwrap` or `expect`, that is the call that is replaced.
        let handled = self.parent(expr, parents).filter(|parent| {
            let is_handler = |name: &str| matches!(name, "unwrap" | "expect");
            !from_ptr && matches!(&self.body[*parent], Expr::MethodCall { method_name, .. } if is_handler(method_name.as_str()))
        });
        let place = match handled {
            Some(parent) => self.place(&self.node(parent)?),
            None => self.place(&node),
        };
        let message = Some(if from_ptr { FROM_PTR } else { FROM_BYTES }.into());
        Some(Seen { lint: Lint::ManualCStrLiterals, expr: Some(expr), node, message, since: C_STR_LITERALS, place })
    }

    /// Whether the crate's edition has `c".."`.
    fn has_c_strings(&self) -> bool {
        self.def.krate(self.db).data(self.db).edition >= Edition::Edition2021
    }

    /// Whether `callee`, in `expr`, is a function of `CStr`, by its own name or by one that a `use` gives it.
    fn c_str_function(&self, expr: ExprId, callee: ExprId) -> Option<()> {
        let of = self.type_of_path(expr, callee)?;
        let is_one = StructSignature::of(self.db, of).name.as_str() == "CStr"
            && is_core(self.db, of.krate(self.db))
            && of.module(self.db).name(self.db).is_some_and(|name| name.as_str() == "c_str");
        is_one.then_some(())
    }

    /// What `expr` is a cast of: `x.cast()` and `x as *const _` are casts of `x`.
    fn cast(&self, expr: ExprId) -> Option<ExprId> {
        match &self.body[expr] {
            Expr::MethodCall { receiver, method_name, args, .. } if args.is_empty() && method_name.as_str() == "cast" => Some(*receiver),
            Expr::Cast { expr, .. } => Some(*expr),
            _ => None,
        }
    }

    /// The expression that `expr` is a part of.
    fn parent(&self, expr: ExprId, parents: &OnceCell<HashMap<ExprId, ExprId>>) -> Option<ExprId> {
        let all = parents.get_or_init(|| {
            let mut all = HashMap::new();
            for (parent, _) in self.body.exprs() {
                self.body.walk_child_exprs(parent, |child| {
                    all.insert(child, parent);
                });
            }
            all
        });
        all.get(&expr).copied()
    }
}

/// What is found of `node`, a macro's call.
fn seen(lint: Lint, within: &Expansion<'_>, node: &SyntaxNode, place: At, message: Cow<'static, str>) -> Seen {
    let node = InFile::new(within.call.into(), node.clone());
    Seen { lint, expr: None, node, message: Some(message), since: 0, place: Some(place) }
}

/// `edition` as a year.
fn year(edition: Edition) -> u16 {
    match edition {
        Edition::Edition2015 => 2015,
        Edition::Edition2018 => 2018,
        Edition::Edition2021 => 2021,
        Edition::Edition2024 => 2024,
    }
}
