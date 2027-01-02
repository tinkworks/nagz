//! `macro_metavars_in_unsafe`: a macro that puts what it is given in an `unsafe` block, where its caller may then do what needs one
//! without writing one.
//!
//! clippy looks at what each call of the crate's writes, so a macro that nothing calls has no finding. A file's outline keeps the
//! `unsafe` blocks of its `macro_rules!` that write a metavariable ([`candidates`]). The crate's pass then matches the crate's
//! calls of those macros against their rules ([`rules`]) and walks what each writes as clippy does ([`walk`]). What it can't tell
//! gives no finding, which [`GAP`] lists. Only the files that have such a macro's name are parsed.

pub(crate) mod walk;

use crate::expansion::rules::{self, Definition};
use crate::gated::{Candidate, Gate, Via, When, builds_of, in_modules, levels_of};
use crate::krate::Crate;
use crate::outline::{At, Item, attrs_between};
use crate::source::LineIndex;
use crate::texts::Texts;
use crate::{Config, Finding, Level, Lint, nesting};
use ra_ap_syntax::ast::{self, HasAttrs, HasName};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(crate) const GAP: &str = "a macro that only a macro calls, a call in a macro's arguments that isn't a whole argument of one of std's, as in `assert!(m!(1) == 1)`, or in the place of a type or \
     a pattern; a call given through a fragment `item`, or one `meta` that is a `cfg` or a level, or a rule with `${..}`, a `cfg` or a level of its own; an argument that \
     the macro hands to another macro (but std's that evaluate it in place), or puts in an `async` or `const` block, or in a field's short form, or that is a macro's call itself or ends in `?` or `.await`; a macro whose name another macro or import of the \
     crate has too, or that isn't directly in a module; one whose first call that writes the block is where the lint is allowed; an argument for one of `core::arch`'s functions, but the first of those of x86 \
     and Arm, as it may be a constant";

const MESSAGE: &str = "this macro expands metavariables in an unsafe block";

/// Whether an attribute of `rules` says `#[macro_export]`, and none `#[doc(hidden)]`. One under a `cfg_attr` isn't known.
fn is_public(rules: &ast::MacroRules) -> bool {
    let texts: Vec<String> = rules.attrs().filter_map(|a| a.meta()).map(|m| crate::modtree::squeeze(m.syntax())).collect();
    let exported = |t: &String| t == "macro_export" || t.starts_with("macro_export(");
    texts.iter().any(exported) && !texts.iter().any(|t| t.starts_with("cfg_attr") || t.starts_with("doc(") && t.contains("hidden"))
}

/// The `unsafe` blocks in the token tree `group` that have a `$` in them, by their places.
fn blocks(group: &SyntaxNode, out: &mut Vec<TextSize>) {
    let mut before = None;
    for child in group.children_with_tokens() {
        match child {
            NodeOrToken::Token(t) if t.kind().is_trivia() => {}
            NodeOrToken::Token(t) => before = Some(t).filter(|t| t.kind() == SyntaxKind::UNSAFE_KW),
            NodeOrToken::Node(n) => {
                let has = |kind| n.descendants_with_tokens().any(|t| t.kind() == kind);
                let opens = n.first_token().is_some_and(|t| t.kind() == SyntaxKind::L_CURLY);
                if let Some(t) = before.take().filter(|_| opens && has(SyntaxKind::DOLLAR)) {
                    out.push(t.text_range().start());
                }
                blocks(&n, out);
            }
        }
    }
}

/// The blocks of the `macro_rules!` that `item` is, each a finding if a call says so.
pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    let Some(rules) = ast::MacroRules::cast(item.clone()).filter(|_| in_modules(item)) else { return };
    let (Some(name), Some(group)) = (rules.name(), rules.token_tree()) else { return };
    let mut found = Vec::new();
    blocks(group.syntax(), &mut found);
    if found.is_empty() {
        return;
    }
    // What an attribute in the macro says of the lint or of a build isn't read.
    let mut tokens = group.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    if tokens.any(|t| t.kind() == SyntaxKind::IDENT && matches!(t.text(), "clippy" | "warnings" | "cfg" | "cfg_attr")) {
        return;
    }
    let via = Via::Expands { name: name.text().trim_start_matches("r#").to_string(), public: is_public(&rules) };
    out.extend(found.into_iter().map(|start| Candidate {
        lint: Lint::MacroMetavarsInUnsafe,
        node: item.clone(),
        start,
        message: MESSAGE.to_string(),
        when: When::Always,
        via: via.clone(),
        traits: Vec::new(),
        hides: Vec::new(),
        asks: None,
        unbuilt: None,
        spare: false,
    }));
}

/// The levels of the blocks that calls make a finding, by the file and the place of each.
type Found = BTreeMap<(PathBuf, At), BTreeSet<Level>>;

/// The names of the macros of `krate` that may be a finding.
fn names<'k>(krate: &Crate<'k>, config: &Config) -> BTreeSet<&'k str> {
    let gated = krate.modules.iter().flat_map(|m| m.items).filter_map(|item| if let Item::Gated(p) = item { Some(p) } else { None });
    let named = gated.filter_map(|p| match &p.gate {
        Gate::Expands { name, public } if *public || config.items.metavars_in_private_macros => Some(name.as_str()),
        _ => None,
    });
    named.collect()
}

/// A file that has the name of a macro that is asked for.
struct File<'t> {
    path: &'t Path,
    text: Cow<'t, str>,
    tree: SyntaxNode,
    /// The module that the file is.
    module: usize,
}

/// Whether the `use` that `name` is in takes it from another crate, or gives it to something else.
fn is_taken_by_a_use(name: &SyntaxNode) -> bool {
    if ast::Rename::can_cast(name.parent().map_or(SyntaxKind::ERROR, |p| p.kind())) {
        return true;
    }
    let Some(tree) = name.ancestors().filter_map(ast::UseTree::cast).last() else { return false };
    let first = tree.path().and_then(|p| p.segments().next()).and_then(|s| s.name_ref());
    // `use name;` hands on the crate's own.
    first.is_none_or(|first| !(first.syntax() == name || matches!(first.text(), "crate" | "self" | "super")))
}

/// Whether `call` is by its name alone, or by `crate::`.
fn is_local(call: &ast::MacroCall) -> bool {
    let Some(path) = call.path() else { return false };
    path.qualifier().is_none_or(|q| q.qualifier().is_none() && q.segment().is_some_and(|s| s.crate_token().is_some()))
}

/// How deep in what macros write clippy takes the expression that `call` writes to be: 1 for a statement, and for the whole of a body that
/// isn't a function's. In the place of an item it writes only bodies. `None` when it writes a type or a pattern, or that isn't known.
fn depth(call: &ast::MacroCall) -> Option<u32> {
    let expr = call.syntax().parent()?;
    if matches!(expr.kind(), SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST | SyntaxKind::ASSOC_ITEM_LIST) {
        return Some(0);
    }
    if expr.kind() != SyntaxKind::MACRO_EXPR {
        return None;
    }
    let around = expr.ancestors().skip(1).find(|a| a.kind() != SyntaxKind::PAREN_EXPR)?;
    Some(match around.kind() {
        SyntaxKind::EXPR_STMT if expr.parent().as_ref() == Some(&around) => 1,
        SyntaxKind::EXPR_STMT => return None,
        // The last three are of an anonymous constant.
        SyntaxKind::CLOSURE_EXPR
        | SyntaxKind::CONST
        | SyntaxKind::STATIC
        | SyntaxKind::VARIANT
        | SyntaxKind::CONST_ARG
        | SyntaxKind::ARRAY_TYPE => 1,
        SyntaxKind::ARRAY_EXPR if around.children_with_tokens().any(|c| c.kind() == SyntaxKind::SEMICOLON) => return None,
        _ => 0,
    })
}

/// A call of a macro that is asked for.
struct Use<'k> {
    /// Its file, by its place among the [`File`]s.
    file: usize,
    name: &'k str,
    call: ast::MacroCall,
    /// The text that `call` is in, when it isn't the file's.
    text: Option<Rc<str>>,
    /// Each depth that it may be at.
    depths: &'static [u32],
    /// The node of the file that it is, or is in.
    node: SyntaxNode,
}

/// The calls that are a whole argument of `call`, a macro of std's that evaluates its arguments in place, and the text that they are in.
fn in_arguments(call: &ast::MacroCall, text: &str, year: u16) -> Vec<(ast::MacroCall, Rc<str>)> {
    let Some(group) = call.token_tree() else { return Vec::new() };
    let Ok(arguments) = rules::expressions(group.syntax(), text, year, false) else { return Vec::new() };
    let calls = arguments.into_iter().filter_map(|at| {
        let list = rules::body(&text[at], year)?;
        let Some(ast::Expr::MacroExpr(e)) = list.tail_expr().filter(|_| list.statements().next().is_none()) else { return None };
        let whole = list.syntax().ancestors().last()?.text().to_string();
        Some((e.macro_call()?, Rc::from(whole)))
    });
    calls.collect()
}

/// The files of `krate` that have one of the names `wanted`. One that can't be read is left out: a finding needs a call that is there.
fn files<'t>(krate: &Crate<'t>, wanted: &BTreeSet<&str>, config: &Config, texts: &'t Texts<'_>) -> Vec<File<'t>> {
    let mut known = HashSet::new();
    let modules = krate.modules.iter().enumerate().filter(|(_, m)| known.insert(m.file));
    let files = modules.filter_map(|(module, m)| {
        let text = texts.read(m.file).filter(|text| wanted.iter().any(|name| text.contains(name)))?;
        let tree = nesting::tree_in(&text, config.edition)?.syntax().clone();
        Some(File { path: m.file, text, tree, module })
    });
    files.collect()
}

/// What the files say of the macros that are asked for.
#[derive(Default)]
struct Named<'k> {
    /// Each `macro_rules!` of a name, with its file.
    definitions: BTreeMap<&'k str, Vec<(usize, ast::MacroRules)>>,
    calls: Vec<Use<'k>>,
    /// The names that may be another macro's too.
    taken: BTreeSet<&'k str>,
}

impl<'k> Named<'k> {
    /// `own` says whether the crate has a macro of a name.
    fn read(&mut self, at: usize, file: &File<'_>, wanted: &BTreeSet<&'k str>, year: u16, own: &dyn Fn(&str) -> bool) {
        let asked = |name: &str| wanted.get(name.trim_start_matches("r#")).copied();
        for node in file.tree.descendants() {
            match node.kind() {
                SyntaxKind::MACRO_RULES => {
                    if let Some(rules) = ast::MacroRules::cast(node)
                        && let Some(name) = rules.name().and_then(|n| asked(n.text()))
                    {
                        self.definitions.entry(name).or_default().push((at, rules));
                    }
                }
                SyntaxKind::MACRO_DEF => {
                    self.taken.extend(ast::MacroDef::cast(node).and_then(|d| d.name()).and_then(|n| asked(n.text())));
                }
                SyntaxKind::MACRO_CALL => {
                    let Some(call) = ast::MacroCall::cast(node.clone()) else { continue };
                    let Some(name) = walk::called(&call) else { continue };
                    if let Some(name) = asked(&name).filter(|_| is_local(&call)) {
                        let depths: &[u32] = match depth(&call) {
                            Some(0) => &[0],
                            Some(_) => &[1],
                            None => &[],
                        };
                        self.calls.push(Use { file: at, name, call, text: None, depths, node });
                    } else if walk::IN_PLACE.contains(&name.as_str()) && !own(&name) {
                        let mut tokens = node.descendants_with_tokens().filter_map(NodeOrToken::into_token);
                        if !tokens.any(|t| asked(t.text()).is_some()) {
                            continue;
                        }
                        for (call, text) in in_arguments(&call, &file.text, year) {
                            if let Some(name) = walk::called(&call).and_then(|n| asked(&n)).filter(|_| is_local(&call)) {
                                // What std's macro writes around it isn't looked at.
                                self.calls.push(Use { file: at, name, call, text: Some(text), depths: &[0, 1], node: node.clone() });
                            }
                        }
                    }
                }
                SyntaxKind::NAME | SyntaxKind::NAME_REF => {
                    if let Some(name) = node.first_token().and_then(|t| asked(t.text()))
                        && node.ancestors().any(|a| a.kind() == SyntaxKind::USE_TREE)
                        && is_taken_by_a_use(&node)
                    {
                        self.taken.insert(name);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The blocks that the calls of `krate` make a finding.
fn found(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>) -> Found {
    let wanted = names(krate, config);
    let mut out = Found::new();
    if wanted.is_empty() {
        return out;
    }
    let items = krate.modules.iter().flat_map(|m| m.items);
    let of_the_crate: HashSet<&str> =
        items.filter_map(|item| if let Item::MacroDef { name, .. } = item { Some(name.as_str()) } else { None }).collect();
    let own = |name: &str| of_the_crate.contains(name);
    let files = files(krate, &wanted, config, texts);
    let mut named = Named::default();
    for (at, file) in files.iter().enumerate() {
        named.read(at, file, &wanted, config.edition, &own);
    }
    // What each node says, once for all the calls in it.
    let mut said = HashMap::new();
    for (name, of_it) in named.definitions.iter().filter(|(name, _)| !named.taken.contains(*name)) {
        let [(defined, rules)] = of_it.as_slice() else { continue };
        let (Some(group), file) = (rules.token_tree(), &files[*defined]) else { continue };
        let definition = Definition::new(group.syntax(), &file.text);
        let lines = LineIndex::new(&file.text);
        for call in named.calls.iter().filter(|c| c.name == *name) {
            let (from, Some(given)) = (&files[call.file], call.call.token_tree()) else { continue };
            // `None`: the call is in no build.
            let Some(attrs) = attrs_between(&call.node, &krate.may_be_set, &mut said) else { continue };
            if builds_of(krate, config, &krate.modules[from.module], &attrs).is_empty() {
                continue;
            }
            let text = call.text.as_deref().unwrap_or(&from.text);
            let expansion = rules::arguments(given.syntax(), text).and_then(|g| definition.expand(&g, text, config.edition, false, false));
            let Ok(expansion) = expansion else { continue };
            let at_each = call.depths.iter().map(|&d| walk::Walk::blocks(&expansion, d, config.edition, &own).unwrap_or_default());
            let blocks = at_each.reduce(|a, b| &a & &b).unwrap_or_default();
            if blocks.is_empty() {
                continue;
            }
            let levels = levels_of(krate, config, Lint::MacroMetavarsInUnsafe, &krate.modules[from.module], &attrs);
            for block in blocks {
                let (line, column) = lines.position(&file.text, TextSize::try_from(block).unwrap_or_default());
                // clippy takes the level where the first call is.
                out.entry((file.path.to_path_buf(), At { line, column })).or_insert_with(|| levels.clone());
            }
        }
    }
    out
}

/// Every finding of the crate.
pub(crate) fn check(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>, out: &mut Vec<(PathBuf, Finding)>) {
    for ((path, At { line, column }), levels) in found(krate, config, texts) {
        crate::work::found(Lint::MacroMetavarsInUnsafe);
        let lint = Lint::MacroMetavarsInUnsafe;
        let suggestion = crate::suggest::always_of(lint);
        let finding = |level| Finding { lint, level, line, column, message: MESSAGE.to_string(), suggestion: suggestion.clone() };
        out.extend(levels.into_iter().map(|level| (path.clone(), finding(level))));
    }
}

#[cfg(test)]
mod tests;
