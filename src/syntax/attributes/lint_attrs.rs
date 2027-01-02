//! `blanket_clippy_restriction_lints`, `deprecated_semver` and `useless_attribute`, ported from clippy 1.100.1's
//! `attrs/blanket_clippy_restriction_lints.rs`, `attrs/deprecated_semver.rs` and `attrs/useless_attribute.rs`: attributes
//! that set a lint's level, or say when something was deprecated, after macros are expanded.
//!
//! `blanket_clippy_restriction_lints` also looks at the command line, where `clippy::restriction` has no place to
//! point to: that case is not reported.

use super::cfg_attrs::is_lint_level;
use super::list::{Class, Entry, List};
use super::meta::{Args, Inner, Meta};
use crate::Lint;
use crate::expansion::Expanded;
use crate::lints::Within;
use crate::source::head_start;
use crate::syntax::Sink;
use crate::work::counted;
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};

/// The lints that read a lint attribute's list, on every item.
pub(super) fn check(list: &List, owner: &SyntaxNode, sink: &mut Sink<'_>) {
    for entry in &list.entries {
        let Entry::Attr { meta, .. } = entry else { continue };
        let Some(items) = meta.list() else { continue };
        let Some(name) = meta.ident() else { continue };
        if is_lint_level(name) {
            for item in items.iter().filter_map(Inner::meta) {
                if name != "allow" && matches!(item.path.as_slice(), [namespace, lint] if namespace == "clippy" && lint == "restriction") {
                    sink(
                        Lint::BlanketClippyRestrictionLints,
                        owner,
                        item.range.start(),
                        "`clippy::restriction` is not meant to be enabled as a group".into(),
                    );
                }
            }
        } else if name == "deprecated" {
            for item in items.iter().filter_map(Inner::meta) {
                if item.has_name("since")
                    && let Args::Value(lit) = &item.args
                    && !lit.string().is_some_and(|since| is_version(&since))
                {
                    sink(
                        Lint::DeprecatedSemver,
                        owner,
                        item.range.start(),
                        "the since field must contain a semver-compliant version".into(),
                    );
                }
            }
        }
    }
}

/// `TBD`, rustc's placeholder, or what the `semver` crate parses as a version.
fn is_version(text: &str) -> bool {
    text == "TBD" || text == "CURRENT_RUSTC_VERSION" || is_semver(text)
}

fn is_semver(text: &str) -> bool {
    let (rest, build) = match text.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (text, None),
    };
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let numbers: Vec<&str> = core.split('.').collect();
    let number =
        |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && (n == "0" || !n.starts_with('0')) && n.parse::<u64>().is_ok();
    let identifiers = |text: &str, leading_zeros: bool| {
        text.split('.').all(|id| {
            !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && (leading_zeros || !(id.bytes().all(|b| b.is_ascii_digit()) && id.len() > 1 && id.starts_with('0')))
        })
    };
    numbers.len() == 3
        && numbers.iter().all(|n| number(n))
        && pre.is_none_or(|p| identifiers(p, false))
        && build.is_none_or(|b| identifiers(b, true))
}

/// `#[allow(..)]` on a `use` or an `extern crate`, where it does nothing for the lints it doesn't name. In what a macro writes, as `within` says, the finding
/// is at the attribute, and [`place_of_a_useless_one`] says where the file has it.
pub(super) fn useless(list: &List, owner: &SyntaxNode, (is_use, within): (bool, bool), sink: &mut Sink<'_>) {
    let is_macro_use = |meta: &Meta| meta.has_name("macro_use");
    let skip_unused_imports = list.entries.iter().any(|e| matches!(e, Entry::Attr { meta, .. } if is_macro_use(meta)))
        || list.undecided.iter().any(|(_, meta)| is_macro_use(meta));
    // Clippy stops at the first that an item like this may have, so nothing is said after one that may be there.
    let ends = |meta: &Meta| ends_the_check(meta, is_use, skip_unused_imports);
    let sure = list.undecided.iter().find(|(_, meta)| ends(meta)).map_or(list.entries.len(), |(before, _)| *before);
    for entry in &list.entries[..sure] {
        let Entry::Attr { start, meta, class: Class::Kept, .. } = entry else { continue };
        if meta.list().is_none() || !meta.ident().is_some_and(is_lint_level) {
            continue;
        }
        if ends(meta) {
            return;
        }
        if within {
            sink(Lint::UselessAttribute, owner, *start, "useless lint attribute".into());
        } else if let Some(line) = first_line(owner, *start)
            && line.text.contains("#[")
        {
            sink(Lint::UselessAttribute, owner, line.start, "useless lint attribute".into());
        }
    }
}

/// Where the file `root` has the finding on a useless attribute that a macro writes: `start` is its place in what `made` has.
///
/// Of one that the call gives that is its line, like anywhere. Clippy looks for the line of one that the definition has at the call, so its finding is on the
/// text between the two: it starts where the attribute ends, and is there only when that text has another attribute.
pub(crate) fn place_of_a_useless_one(root: &SyntaxNode, made: &Expanded, start: TextSize) -> Option<TextSize> {
    let token = made.root.token_at_offset(start).right_biased()?;
    let attr = token.parent_ancestors().find(|n| n.kind() == SyntaxKind::ATTR)?;
    let has_one = |text: &str| text.contains("#[");
    if made.has(&attr, Within::Given) {
        return first_line(root, made.in_file(start)?).filter(|line| has_one(&line.text)).map(|line| line.start);
    }
    // What a `cfg_attr` gives ends before that does.
    let end = made.end_in_the_definition(&attr).filter(|_| start == attr.text_range().start())?;
    let call = first_line(root, head_start(&made.call))?.start;
    let between = TextRange::new(end.min(call), end.max(call));
    has_one(&root.text().slice(between).to_string()).then(|| between.start())
}

/// Does the attribute `meta` set the level of a lint that a `use`, or an `extern crate`, may have for itself?
fn ends_the_check(meta: &Meta, is_use: bool, skip_unused_imports: bool) -> bool {
    if !meta.ident().is_some_and(is_lint_level) {
        return false;
    }
    meta.list().into_iter().flatten().any(|lint| {
        if !is_use {
            let word = |name: &str| matches!(lint, Inner::Meta(m) if is_word(m, name));
            return (word("unused_imports") && skip_unused_imports) || word("unused_extern_crates");
        }
        // A name that clippy doesn't read as a lint's ends it too.
        let Inner::Meta(m) = lint else { return true };
        match m.path.as_slice() {
            [name] => USE_RUSTC.contains(&name.as_str()),
            [namespace, name] => namespace != "clippy" || USE_CLIPPY.contains(&name.as_str()),
            _ => true,
        }
    })
}

fn is_word(meta: &Meta, name: &str) -> bool {
    meta.is_word() && meta.has_name(name)
}

const USE_RUSTC: &[&str] = &[
    "ambiguous_glob_reexports",
    "dead_code",
    "deprecated",
    "deprecated_in_future",
    "exported_private_dependencies",
    "hidden_glob_reexports",
    "unreachable_pub",
    "unused",
    "unused_braces",
    "unused_import_braces",
    "unused_imports",
    "redundant_imports",
];

const USE_CLIPPY: &[&str] = &[
    "wildcard_imports",
    "enum_glob_use",
    "redundant_pub_crate",
    "macro_use_imports",
    "unsafe_removed_from_name",
    "module_name_repetitions",
    "single_component_path_imports",
    "disallowed_types",
    "unused_trait_names",
    "allow_attributes",
];

/// A line of the file without its indentation.
struct Line {
    start: TextSize,
    text: String,
}

/// The line that has the character at `at`, from its first character that isn't whitespace to its end.
fn first_line(node: &SyntaxNode, at: TextSize) -> Option<Line> {
    let root = node.ancestors().last()?;
    let token = root.token_at_offset(at).right_biased()?;
    let token_start = token.text_range().start();
    let before = &token.text()[..usize::from(at - token_start)];
    let line_start = if let Some(newline) = before.rfind('\n') {
        token_start + TextSize::try_from(newline + 1).ok()?
    } else {
        let back = counted(std::iter::successors(token.prev_token(), SyntaxToken::prev_token));
        let found = back.into_iter().find(|t| t.text().contains('\n'));
        match found {
            Some(t) => t.text_range().start() + TextSize::try_from(t.text().rfind('\n')? + 1).ok()?,
            None => TextSize::from(0),
        }
    };
    let first = root.token_at_offset(line_start).right_biased()?;
    let mut line = String::new();
    for t in counted(std::iter::successors(Some(first), SyntaxToken::next_token)) {
        let from = usize::from(line_start.max(t.text_range().start()) - t.text_range().start());
        let text = t.text().get(from..)?;
        if let Some(end) = text.find('\n') {
            line.push_str(&text[..end]);
            break;
        }
        line.push_str(text);
    }
    let trimmed = line.trim_start();
    let indent = TextSize::try_from(line.len() - trimmed.len()).ok()?;
    Some(Line { start: line_start + indent, text: trimmed.to_string() })
}
