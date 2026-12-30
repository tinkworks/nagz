//! `disallowed_macros`, ported from clippy 1.100.1's `disallowed_macros.rs`: a call, a `derive` or an attribute of a macro of clippy.toml's
//! `disallowed-macros`.
//!
//! Clippy sees no calls: rustc has expanded them. It looks at where each expression, statement, type, pattern, item and attribute that is
//! left comes from, and says so of every macro that this went through. So a call has a finding when the macro wrote some of what is left, or
//! hands it to another that did, and none when all of it is from the arguments, or nothing is left. Where the call is written says where the
//! finding is: in the definition of another macro, when that has it.
//!
//! It looks at the attributes first, of all the crate, and at each expansion once. So a macro that writes an attribute (`matches!` and
//! `thread_local!` do, and all of std's derives) has the levels of the crate itself, whatever an `#[allow]` around the call says.
//!
//! What the configured paths name is in [`super::disallowed`].

use super::bodies::{Found, Verdict, bodies_of, place};
use super::cfgs_on;
use super::disallowed::{Items, Said, Wanted, written};
use super::made::Of;
use super::spans::{Expansion, Spans, call_tokens, derive_tokens, ends, tokens};
use crate::Lint;
use ra_ap_hir_def::expr_store::ExpressionStore;
use ra_ap_hir_def::nameres::DefMap;
use ra_ap_hir_def::{BuiltinDeriveImplId, ExpressionStoreOwnerId, HasModule, Lookup as _, ModuleDefId};
use ra_ap_hir_expand::builtin::{BuiltinAttrExpander, BuiltinFnLikeExpander, EagerExpander};
use ra_ap_hir_expand::{ExpandTo, HirFileId, InFile, MacroCallId, MacroCallKind, MacroDefKind};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::Crate;
use ra_ap_ide_db::span::FileAstId;
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, ast};
use std::collections::{HashMap, HashSet};

const LINT: Lint = Lint::DisallowedMacros;

/// What an expansion leaves of what its macro wrote.
#[derive(Clone, Copy, Default)]
struct Left {
    any: bool,
    attribute: bool,
}

struct Reader<'a> {
    db: &'a RootDatabase,
    spans: &'a Spans,
    krate: Crate,
    items: &'a Items,
    wanted: &'a Wanted,
}

/// Puts what the lint has to say of the macros called in the code of `of`, and around the items in its blocks, in `out`.
pub(super) fn read(of: &Of<'_>, items: &Items, wanted: &Wanted, out: &mut Found) {
    if wanted.macros.names.is_empty() {
        return;
    }
    let mut calls: Vec<MacroCallId> = of.map.expansions().map(|(_, id)| *id).collect();
    let mut derives = Vec::new();
    let scopes = blocks_of(of.db, of.body);
    for scope in &scopes {
        among_items(of.db, scope, &mut calls, &mut derives);
    }
    let reader = Reader { db: of.db, spans: of.spans, krate: of.def.krate(of.db), items, wanted };
    reader.read(&calls, &derives, &scopes, out);
}

/// The items in the blocks of `store`.
fn blocks_of<'db>(db: &'db RootDatabase, store: &'db ExpressionStore) -> Vec<&'db DefMap> {
    // Only an expression has a block.
    let has_code = store.expr_roots().next().is_some();
    if has_code { store.blocks(db).map(|(_, scope)| scope).collect() } else { Vec::new() }
}

/// Puts what the lint has to say of the macros called among the items of the modules of `map` in `out`.
pub(super) fn of_items(db: &RootDatabase, map: &DefMap, items: &Items, wanted: &Wanted, spans: &Spans, out: &mut Found) {
    if wanted.macros.names.is_empty() {
        return;
    }
    let (mut calls, mut derives) = (Vec::new(), Vec::new());
    among_items(db, map, &mut calls, &mut derives);
    Reader { db, spans, krate: map.krate(), items, wanted }.read(&calls, &derives, &[map], out);
}

/// Adds the calls of macros that are among the items of the modules of `map`, and the `derive`s of std's, which rust-analyzer doesn't expand.
fn among_items(db: &RootDatabase, map: &DefMap, calls: &mut Vec<MacroCallId>, derives: &mut Vec<BuiltinDeriveImplId>) {
    for (_, module) in map.modules() {
        calls.extend(module.scope.all_macro_calls());
        derives.extend(module.scope.builtin_derive_impls());
        for of in module.scope.impls() {
            calls.extend(of.impl_items(db).macro_calls().map(|(_, id)| id));
        }
        for item in module.scope.declarations() {
            if let ModuleDefId::TraitId(of) = item {
                calls.extend(of.trait_items(db).macro_calls().map(|(_, id)| id));
            }
        }
    }
}

impl Reader<'_> {
    /// Of `calls` and `derives`, which are those in some code and among the items of `scopes`.
    fn read(&self, calls: &[MacroCallId], derives: &[BuiltinDeriveImplId], scopes: &[&DefMap], out: &mut Found) {
        let mut known = HashSet::new();
        let calls: Vec<MacroCallId> = calls.iter().copied().filter(|call| known.insert(*call)).collect();
        let is_listed = |call: &MacroCallId| self.items.of_macro(self.krate, call.loc(self.db).def).is_some();
        let listed: Vec<MacroCallId> = calls.iter().copied().filter(is_listed).collect();
        let mut left = if listed.is_empty() { HashMap::new() } else { self.left(&calls) };
        // One that makes items may have an attribute in the code of one, as `thread_local!` has.
        let is_open = |call: &MacroCallId| left.get(call).is_some_and(|left: &Left| left.any && !left.attribute);
        let open: HashSet<MacroCallId> = listed.into_iter().filter(is_open).collect();
        if !open.is_empty() {
            let more = self.in_the_code_of(&open, scopes);
            if !more.is_empty() {
                left = self.left(&[calls.clone(), more].concat());
            }
        }
        for call in calls {
            self.call(call, left.get(&call).copied().unwrap_or_default(), out);
        }
        let mut known = HashSet::new();
        for derive in derives {
            let loc = derive.loc(self.db);
            // One `derive` may be of two traits.
            if known.insert((loc.adt, loc.derive_attr_id, loc.derive_index)) {
                self.derive(*derive, out);
            }
        }
    }

    /// The calls in the code of the items of `scopes` that one of `makers` made.
    fn in_the_code_of(&self, makers: &HashSet<MacroCallId>, scopes: &[&DefMap]) -> Vec<MacroCallId> {
        let is_made = |def: &ExpressionStoreOwnerId| {
            let around = |call: &MacroCallId| call.loc(self.db).kind.file_id().macro_file();
            std::iter::successors(place(self.db, *def).0.macro_file(), around).any(|call| makers.contains(&call))
        };
        let (mut out, mut scopes) = (Vec::new(), scopes.to_vec());
        while let Some(scope) = scopes.pop() {
            let mut all = Vec::new();
            bodies_of(self.db, scope, &mut all);
            for def in all.into_iter().filter(is_made) {
                let (body, map) = ExpressionStore::with_source_map(self.db, def);
                out.extend(map.expansions().map(|(_, id)| *id));
                for scope in blocks_of(self.db, body) {
                    among_items(self.db, scope, &mut out, &mut Vec::new());
                    scopes.push(scope);
                }
            }
        }
        out
    }

    /// Whether `call` is read by another macro that takes what it gives, and leaves nothing of its own: in the arguments of an `env!`, or as the
    /// text of a `format!` that has a `{}`. rustc keeps a text without one as it is.
    fn is_taken(&self, call: MacroCallId) -> bool {
        let MacroCallKind::FnLike { ast_id, .. } = &call.loc(self.db).kind else { return false };
        let is_text = || {
            let node = ast_id.to_node(self.db).syntax().parent()?;
            let around = node.parent().and_then(ast::FormatArgsExpr::cast)?;
            Some(around.template()?.syntax() == &node)
        };
        let has_a_place = || HirFileId::from(call).parse_or_expand(self.db).text().to_string().replace("{{", "").contains('{');
        self.is_an_argument(ast_id.file_id) || (is_text().unwrap_or(false) && has_a_place())
    }

    /// Whether `file` is the arguments of a macro of std's that has the macros in them expanded first.
    fn is_an_argument(&self, file: HirFileId) -> bool {
        file.macro_file().is_some_and(|around| {
            let loc = around.loc(self.db);
            matches!(loc.def.kind, MacroDefKind::BuiltInEager(..)) && matches!(loc.kind, MacroCallKind::FnLike { eager: None, .. })
                || self.is_an_argument(loc.kind.file_id())
        })
    }

    /// What is left of each of `calls`, which are all of those in some code.
    fn left(&self, calls: &[MacroCallId]) -> HashMap<MacroCallId, Left> {
        let mut out = HashMap::new();
        for &call in calls {
            let loc = call.loc(self.db);
            if self.is_taken(call) {
                continue;
            }
            match &loc.def.kind {
                // The first three say where the outermost call is, an `include!`d file is its own, and of a `derive` its macros are left.
                MacroDefKind::BuiltIn(_, BuiltinFnLikeExpander::Line | BuiltinFnLikeExpander::File | BuiltinFnLikeExpander::Column)
                | MacroDefKind::BuiltInEager(_, EagerExpander::Include)
                | MacroDefKind::BuiltInAttr(_, BuiltinAttrExpander::Derive | BuiltinAttrExpander::DeriveConst) => {}
                MacroDefKind::BuiltIn(_, BuiltinFnLikeExpander::CfgSelect)
                | MacroDefKind::Declarative(..)
                | MacroDefKind::ProcMacro(..) => self.scan(call, &mut out),
                MacroDefKind::BuiltIn(..) | MacroDefKind::BuiltInEager(..) | MacroDefKind::UnimplementedBuiltIn(_) => {
                    self.mark(Some(call), false, &mut out);
                }
                MacroDefKind::BuiltInAttr(..) | MacroDefKind::BuiltInDerive(..) => self.mark(Some(call), true, &mut out),
            }
        }
        out
    }

    /// Says of `call` and of each macro that it comes through that something is left: rustc's `macro_backtrace`.
    fn mark(&self, mut call: Option<MacroCallId>, attribute: bool, out: &mut HashMap<MacroCallId, Left>) {
        while let Some(of) = call {
            let left = out.entry(of).or_default();
            if left.any && (left.attribute || !attribute) {
                return;
            }
            left.any = true;
            left.attribute |= attribute;
            call = self.writer_of(of);
        }
    }

    /// The macro that wrote `call`, or a part of it, as the `!(..)` of a `$name!(..)`.
    fn writer_of(&self, call: MacroCallId) -> Option<MacroCallId> {
        let loc = call.loc(self.db);
        let within = Expansion { db: self.db, spans: self.spans, call: loc.kind.file_id().macro_file()? };
        let parts = call_tokens(self.db, loc)?;
        within.writer(parts.first()?).or_else(|| within.writer(parts.last()?))
    }

    /// Looks at what `call` made. The macros that are called there are looked at by themselves.
    fn scan(&self, call: MacroCallId, out: &mut HashMap<MacroCallId, Left>) {
        let within = Expansion { db: self.db, spans: self.spans, call };
        let loc = call.loc(self.db);
        let root = HirFileId::from(call).parse_or_expand(self.db);
        // The parentheses around an expression are a part of a statement alone.
        let is_statement = matches!(loc.kind, MacroCallKind::FnLike { expand_to: ExpandTo::Statements, .. });
        let keeps_parens = |around: &SyntaxNode| match around.kind() {
            SyntaxKind::PAREN_EXPR => is_statement && around.parent().is_some_and(|n| n.kind() == SyntaxKind::MACRO_STMTS),
            SyntaxKind::PAREN_TYPE | SyntaxKind::PAREN_PAT => false,
            _ => true,
        };
        let options = loc.krate.cfg_options(self.db);
        let start = |node: SyntaxNode| Some(tokens(&node).find(|t| !within.is_put_around(t))?.text_range().start());
        let statements: HashSet<_> = root.children().filter(|_| is_statement).filter_map(start).collect();
        let mut todo = vec![root];
        while let Some(node) = todo.pop() {
            for part in node.children_with_tokens() {
                match part {
                    NodeOrToken::Token(token) => {
                        let drops = matches!(token.kind(), SyntaxKind::L_PAREN | SyntaxKind::R_PAREN) && !keeps_parens(&node);
                        if !drops && !token.kind().is_trivia() && !within.is_put_around(&token) {
                            self.mark(within.writer(&token), false, out);
                            if within.is_put_there(&token, statements.contains(&token.text_range().start())) {
                                self.mark(Some(call), false, out);
                            }
                        }
                    }
                    NodeOrToken::Node(attr) if attr.kind() == SyntaxKind::ATTR => {
                        if is_left(&attr) {
                            self.mark(attr.first_token().and_then(|hash| within.writer(&hash)), true, out);
                        }
                    }
                    NodeOrToken::Node(of) if of.kind() == SyntaxKind::MACRO_CALL => {}
                    NodeOrToken::Node(of) => {
                        if cfgs_on(&of).iter().all(|cfg| options.check(cfg) != Some(false)) {
                            todo.push(of);
                        }
                    }
                }
            }
        }
    }

    fn call(&self, call: MacroCallId, left: Left, out: &mut Found) {
        let loc = call.loc(self.db);
        let Some(tokens) = call_tokens(self.db, loc) else { return };
        let node = match &loc.kind {
            MacroCallKind::FnLike { ast_id, .. } => ast_id.to_node(self.db).syntax().clone(),
            MacroCallKind::Attr { .. } | MacroCallKind::Derive { .. } => loc.to_node(self.db).value,
        };
        let name = match ast::MacroCall::cast(node.clone()) {
            Some(call) => call.path().and_then(|path| path.segment()?.name_ref()?.syntax().first_token()),
            // The last name of a path, before the arguments of an attribute.
            None => tokens
                .iter()
                .filter(|t| !matches!(t.kind(), SyntaxKind::POUND | SyntaxKind::L_BRACK))
                .take_while(|t| t.kind().is_any_identifier() || matches!(t.kind(), SyntaxKind::COLON | SyntaxKind::COLON2))
                .last()
                .cloned(),
        };
        let paths = self.items.of_macro(self.krate, loc.def);
        self.say(InFile::new(loc.kind.file_id(), node), &tokens, name, paths, left, out);
    }

    /// A `derive` of std's, which writes an `#[automatically_derived]`.
    fn derive(&self, derive: BuiltinDeriveImplId, out: &mut Found) {
        let loc = derive.loc(self.db);
        let ast_id = match loc.adt {
            ra_ap_hir_def::AdtId::StructId(s) => s.lookup(self.db).id.map(FileAstId::upcast),
            ra_ap_hir_def::AdtId::EnumId(e) => e.lookup(self.db).id.map(FileAstId::upcast),
            ra_ap_hir_def::AdtId::UnionId(u) => u.lookup(self.db).id.map(FileAstId::upcast),
        };
        let Some(paths) = self.items.of_derive(self.krate, loc.trait_.name().as_str()) else { return };
        let krate = loc.adt.krate(self.db);
        let Some((node, tokens)) = derive_tokens(self.db, krate, ast_id, loc.derive_attr_id, loc.derive_index) else { return };
        let left = Left { any: true, attribute: true };
        self.say(InFile::new(ast_id.file_id, node), &tokens, tokens.last().cloned(), Some(paths), left, out);
    }

    /// Says what there is to say of the call at `tokens`, whose macro `name` names. One by a name of the list that has no finding was looked at.
    fn say(
        &self,
        node: InFile<SyntaxNode>,
        tokens: &[SyntaxToken],
        name: Option<SyntaxToken>,
        paths: Option<super::disallowed::Paths>,
        left: Left,
        out: &mut Found,
    ) {
        let (db, spans) = (self.db, self.spans);
        let (Some(first), Some(last), Some(name)) = (tokens.first(), tokens.last(), name) else { return };
        let is_one = paths.is_some() && left.any;
        if !is_one && !self.wanted.macros.names.contains(name.text().trim_start_matches("r#")) {
            return;
        }
        // What a macro of std's writes is in std.
        let within = node.file_id.macro_file().map(|call| Expansion { db, spans, call });
        let writer = within.and_then(|within| within.writer(first));
        if writer.is_some_and(|by| by.loc(db).def.krate.data(db).origin.is_lang()) {
            return;
        }
        let at = ends(db, spans, node.file_id, first, last);
        let key = written(db, spans, &node, &name).0.1.start();
        let verdict = if is_one { Verdict::Fires("") } else { Verdict::Quiet };
        let paths = paths.filter(|_| is_one).unwrap_or_default();
        Said { lint: LINT, node, place: at, key, verdict, within: None, of_crate: left.attribute, paths }.put(db, out);
    }
}

/// Whether the attribute `attr` is there when everything is expanded: not a `cfg`, a `derive` or a macro.
fn is_left(attr: &SyntaxNode) -> bool {
    let Some(path) = ast::Attr::cast(attr.clone()).and_then(|attr| attr.path()) else { return true };
    let name = path.syntax().text().to_string();
    match name.split_once("::") {
        Some((tool, _)) => matches!(tool.trim(), "clippy" | "diagnostic" | "miri" | "rustfmt"),
        None => !matches!(name.as_str(), "bench" | "cfg" | "cfg_attr" | "derive" | "global_allocator" | "test"),
    }
}
