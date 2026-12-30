//! What `empty_line_after_doc_comments` and `empty_line_after_outer_attr` suggest.

use super::{At, Edit, Suggestion, edit, either, insert, maybe};
use crate::modtree::attr_text;
use crate::source::head_start;
use crate::syntax::{Gap, gaps, stays};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextRange, TextSize};

const ONE: TextSize = TextSize::new(1);

/// Without the empty lines, and what else the attributes or the docs may be there for.
pub(super) fn empty(at: &At<'_>) -> Option<Suggestion> {
    let gaps = gaps(at.node)?;
    let first = gaps.first()?.before.last()?;
    let runs: Vec<TextRange> = gaps.iter().flat_map(|g| g.empty.iter().copied()).collect();
    // Of a line that ends in `\r\n`, clippy's places are in another text.
    if first.text_range().start() != at.start || runs.iter().any(|&run| at.source(run).contains('\r')) {
        return None;
    }
    let lines: Vec<TextRange> = runs.iter().flat_map(|&run| lines_in(at, run)).collect();
    let (noun, are, them) = if lines.len() > 1 { ("lines", "are", "them") } else { ("line", "is", "it") };
    let removed = maybe(format!("if the empty {noun} {are} unintentional, remove {them}"), runs.iter().map(|&run| edit(run, "")).collect());

    let is_doc = first.kind() == SyntaxKind::DOC_COMMENT;
    let stops = || gaps.iter().flat_map(|g| &g.before);
    let other = if is_doc && gaps.iter().any(|g| g.comment) {
        let edits = stops().flat_map(|stop| commented_out(at, stop)).collect();
        maybe(format!("if the doc comment should not document {} then comment it out", item(at.node)?), edits)
    } else {
        let edits: Vec<Edit> = stops().filter_map(made_inner).collect();
        let of_module = !edits.is_empty() && is_first(at.node)?;
        // Whether a file is a module or a whole crate, which the help says, isn't said in it.
        if of_module && at.node.parent()?.kind() == SyntaxKind::SOURCE_FILE {
            return None;
        }
        let help = if is_doc {
            "if the comment should document the parent module use an inner doc comment"
        } else {
            "if the attribute should apply to the parent module use an inner attribute"
        };
        if of_module { maybe(help, edits) } else { None }
    };

    let is_line = |stop: &SyntaxNode| stop.kind() == SyntaxKind::DOC_COMMENT && at.source(stop.text_range()).starts_with("//");
    let is_text = |g: &Gap| !g.comment && g.next.as_ref().is_some_and(is_line);
    let included = if is_line(first) && gaps.iter().all(is_text) {
        let new = format!("{}///", at.indentation(at.start));
        let edits = lines.iter().map(|&line| edit(line, new.clone())).collect();
        maybe(format!("if the documentation should include the empty {noun} include {them} in the comment"), edits)
    } else {
        None
    };
    either([removed, other, included])
}

/// The empty lines of a run, each without its end.
fn lines_in(at: &At<'_>, run: TextRange) -> Vec<TextRange> {
    let mut start = run.start() + ONE;
    let mut out = Vec::new();
    for line in at.source(run)[1..].split('\n') {
        let end = start + TextSize::of(line);
        out.push(TextRange::new(start, end));
        start = end + ONE;
    }
    out
}

fn commented_out(at: &At<'_>, stop: &SyntaxNode) -> Vec<Edit> {
    let range = stop.text_range();
    let text = at.source(range);
    if text.starts_with("/*") {
        // The second asterisk is what makes it a doc comment.
        vec![edit(TextRange::at(range.start() + ONE, ONE), "")]
    } else if text.contains('\n') {
        vec![insert(range.start(), "/* "), insert(range.end(), " */")]
    } else {
        vec![insert(range.start(), "// ")]
    }
}

/// The attributes that mean nothing on what they are in, as clippy lists them.
const OUTER_ONLY: &[&str] = &[
    "automatically_derived",
    "cold",
    "derive",
    "do_not_recommend",
    "export_name",
    "global_allocator",
    "ignore",
    "inline",
    "instruction_set",
    "link_name",
    "link_ordinal",
    "link_section",
    "macro_export",
    "must_use",
    "no_link",
    "no_mangle",
    "non_exhaustive",
    "on_unimplemented",
    "panic_handler",
    "path",
    "proc_macro",
    "proc_macro_attribute",
    "proc_macro_derive",
    "repr",
    "should_panic",
    "target_feature",
    "test",
    "track_caller",
    "used",
];

fn is_outer_only(attr: &str) -> bool {
    let attr = attr.strip_prefix("unsafe(").unwrap_or(attr);
    OUTER_ONLY.contains(&attr.split(['(', ')', '=', '[', '{']).next().unwrap_or(attr))
}

fn made_inner(stop: &SyntaxNode) -> Option<Edit> {
    let start = stop.text_range().start();
    match ast::Attr::cast(stop.clone()) {
        Some(attr) if is_outer_only(&attr_text(&attr)) => None,
        Some(_) => Some(insert(start + ONE, "!")),
        None => Some(edit(TextRange::at(start + ONE + ONE, ONE), "!")),
    }
}

/// Whether `node` is the first item of a module or a file; `None` when the build or a macro has a say in that.
fn is_first(node: &SyntaxNode) -> Option<bool> {
    let parent = node.parent()?;
    let in_module = parent.parent().is_none_or(|p| p.kind() == SyntaxKind::MODULE);
    if !in_module || !matches!(parent.kind(), SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST) {
        return Some(false);
    }
    let start = head_start(node);
    let mut before = parent.children().take_while(|n| head_start(n) < start).filter_map(ast::Item::cast).peekable();
    if before.peek().is_none() {
        return Some(true);
    }
    // One that is surely there makes it another.
    before.any(|i| !matches!(i, ast::Item::MacroCall(_)) && stays(i.syntax())).then_some(false)
}

/// The item as clippy names it.
fn item(node: &SyntaxNode) -> Option<String> {
    let (kind, name) = match ast::Item::cast(node.clone())? {
        ast::Item::Fn(i) => ("function", i.name()),
        ast::Item::Struct(i) => ("struct", i.name()),
        ast::Item::Enum(i) => ("enum", i.name()),
        ast::Item::Union(i) => ("union", i.name()),
        ast::Item::Trait(i) => ("trait", i.name()),
        ast::Item::Module(i) => ("module", i.name()),
        ast::Item::Const(i) => ("constant item", i.name()),
        ast::Item::Static(i) => ("static item", i.name()),
        ast::Item::TypeAlias(i) => ("type alias", i.name()),
        ast::Item::Impl(_) | ast::Item::Use(_) => return Some("the following item".into()),
        _ => return None,
    };
    let name = name?.text().to_string();
    Some(format!("{kind} `{}`", name.strip_prefix("r#").unwrap_or(&name)))
}
