//! The attributes of one node as clippy's later passes see them: after `cfg` and `cfg_attr` are settled and the
//! attributes that are macros are gone.
//!
//! A `cfg` that holds stays as a trace of itself, and so does a `cfg_attr`, which gives what it holds in its place when
//! its predicate does. What a predicate says is [`crate::cfg::known_in`]: what a clippy run settles on every target, and
//! nothing for a feature or a target. An attribute under a predicate that isn't settled is no entry but one of
//! [`List::undecided`]: a lint that such an attribute would silence asks there, so that what is found from this list is a
//! subset of what clippy finds. Where a `cfg_attr` asks for `test`, each build has a list of its own
//! ([`in_build`]), and where a feature or a target decides, one by what the run here is known to have ([`here`]).

use super::meta::{Args, Attr, Inner, Meta};
use crate::Config;
use crate::builds::Features;
use crate::source;
use crate::syntax::empty_lines::{self, Kind};
use crate::work::counted;
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextRange, TextSize};

/// What a name is when clippy looks: [`empty_lines::kind`]'s answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::syntax) enum Class {
    /// One of rustc's or of a tool's: it stays on the item.
    Kept,
    /// A macro of std's: it is gone.
    Gone,
    /// A macro, or a derive's helper.
    Unknown,
}

/// One attribute of the list.
#[derive(Clone, Debug)]
pub(in crate::syntax) enum Entry {
    /// A doc comment, as it is written.
    Doc { inner: bool, block: bool, start: TextSize, range: TextRange, text: String },
    /// An attribute. `start` is where its span starts: the `#`, or inside the `cfg_attr` that gave it.
    Attr { inner: bool, start: TextSize, meta: Meta, class: Class },
    /// A `cfg` that holds.
    CfgTrace { inner: bool, start: TextSize },
    /// A `cfg_attr`.
    CfgAttrTrace { inner: bool, start: TextSize },
}

impl Entry {
    pub(in crate::syntax) fn inner(&self) -> bool {
        match self {
            Entry::Doc { inner, .. } | Entry::Attr { inner, .. } | Entry::CfgTrace { inner, .. } | Entry::CfgAttrTrace { inner, .. } => {
                *inner
            }
        }
    }

    pub(in crate::syntax) fn start(&self) -> TextSize {
        match self {
            Entry::Doc { start, .. } | Entry::Attr { start, .. } | Entry::CfgTrace { start, .. } | Entry::CfgAttrTrace { start, .. } => {
                *start
            }
        }
    }
}

/// The list of one node.
#[derive(Debug, Default)]
pub(in crate::syntax) struct List {
    /// In order: those before the item, then those inside it.
    pub(in crate::syntax) entries: Vec<Entry>,
    /// A `cfg` that doesn't hold in a clippy run takes the node away.
    pub(in crate::syntax) removed: bool,
    /// Docs that this can't read: a `doc` that is no string, or one in a `cfg_attr` that is on in some builds.
    pub(in crate::syntax) docs_unknown: bool,
    /// What a `cfg_attr` gives if a feature or a target says so, each with the number of entries before it.
    pub(in crate::syntax) undecided: Vec<(usize, Meta)>,
    /// What a `cfg_attr` gives is settled in the build with `cfg(test)` or in the one without it, and not for both at once.
    pub(in crate::syntax) by_build: bool,
}

impl List {
    /// Where the first attribute that stays is.
    pub(in crate::syntax) fn first(&self) -> Option<TextSize> {
        self.entries.iter().find(|e| !matches!(e, Entry::Attr { class: Class::Gone, .. })).map(Entry::start)
    }
}

/// The attributes written on `node` and, in the body of an item or block, inside it. `on` are the package's features.
pub(in crate::syntax) fn of(node: &SyntaxNode, on: &Features) -> List {
    list(node, None, on)
}

/// [`of`], in the build that has `cfg(test)` or not, as `test` says.
pub(in crate::syntax) fn in_build(node: &SyntaxNode, test: bool, on: &Features) -> List {
    list(node, Some(test), on)
}

/// [`in_build`], where what a `cfg_attr` for a feature or a target gives is there when the run here is known to have it.
pub(in crate::syntax) fn here(node: &SyntaxNode, test: bool, config: &Config) -> List {
    let known = |when: &str| config.surely_here(when, test);
    list_with(node, Build { test: Some(test), on: &config.features, known: Some(&known) })
}

/// Whether a predicate holds, where that is known.
type Known<'a> = &'a dyn Fn(&str) -> Option<bool>;

/// The build that a list is of.
#[derive(Clone, Copy)]
struct Build<'a> {
    /// Whether it has `cfg(test)`, where that is said.
    test: Option<bool>,
    /// The package's features.
    on: &'a Features,
    /// What the run here says of a predicate that every other leaves open.
    known: Option<Known<'a>>,
}

impl Build<'_> {
    /// Whether the predicate holds: in the build with `cfg(test)` or without it, or when nothing says which, in both.
    fn holds(&self, predicate: &str) -> Option<bool> {
        let Build { test, on, .. } = *self;
        test.map_or_else(|| crate::cfg::known_in(predicate, on), |test| crate::cfg::holds_in(predicate, test, on))
    }

    /// The same of the predicate of a `cfg_attr`, or of a `cfg` in one.
    fn gives(&self, predicate: &str) -> Option<bool> {
        self.holds(predicate).or_else(|| self.known?(predicate))
    }
}

fn list(node: &SyntaxNode, test: Option<bool>, on: &Features) -> List {
    list_with(node, Build { test, on, known: None })
}

fn list_with(node: &SyntaxNode, build: Build<'_>) -> List {
    let mut list = List::default();
    for child in written(node) {
        let at = child.text_range().start();
        if let Some(attr) = ast::Attr::cast(child.clone()) {
            let parsed = Attr::of(&attr);
            // A `doc` that is no string, such as `include_str!`, says something this can't read.
            list.docs_unknown |= parsed.meta.is_none() && crate::modtree::attr_text(&attr).starts_with("doc");
            expand(&parsed, build, &mut list);
        } else if let Some(token) = child.first_token() {
            let inner = token.kind() == SyntaxKind::INNER_DOC_COMMENT;
            let text = token.text().trim_end_matches('\r').to_string();
            list.entries.push(Entry::Doc { inner, block: text.starts_with("/*"), start: at, range: child.text_range(), text });
        }
    }
    list
}

/// The attributes and doc comments of `node` in the order a parser gives them: its own, then those in its body.
pub(in crate::syntax) fn written(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    let leading = |n: &SyntaxNode| {
        // Most nodes have none, and are asked in the green tree, which allocates nothing.
        if crate::syntax::leading(n).next().is_none() {
            return Vec::new();
        }
        counted(n.children()).take_while(|c| matches!(c.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT)).collect::<Vec<_>>()
    };
    let own = if ast::AnyHasAttrs::can_cast(node.kind()) || node.kind() == SyntaxKind::MACRO_EXPR { leading(node) } else { Vec::new() };
    let body = match node.kind() {
        SyntaxKind::FN => node.last_child().and_then(|b| b.first_child()).filter(|b| b.kind() == SyntaxKind::STMT_LIST),
        // A block that is a statement or a value has its own; that of a function, a loop or a branch is theirs.
        SyntaxKind::BLOCK_EXPR if node.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::EXPR_STMT | SyntaxKind::LET_STMT)) => {
            node.children().find(|b| b.kind() == SyntaxKind::STMT_LIST)
        }
        SyntaxKind::LOOP_EXPR | SyntaxKind::WHILE_EXPR | SyntaxKind::FOR_EXPR => {
            let body = node.children().find(|b| b.kind() == SyntaxKind::BLOCK_EXPR);
            body.and_then(|b| b.children().find(|b| b.kind() == SyntaxKind::STMT_LIST))
        }
        SyntaxKind::EXTERN_BLOCK | SyntaxKind::IMPL | SyntaxKind::MODULE | SyntaxKind::TRAIT => node.last_child(),
        _ => None,
    };
    let inside = body.map_or_default(|b| leading(&b));
    own.into_iter().chain(inside)
}

/// `meta` as the text that [`crate::modtree::attr_text`] makes of an attribute: no spaces.
pub(in crate::syntax) fn render(meta: &Meta) -> String {
    let mut out = meta.path.iter().map(|s| if s == "{{root}}" { "" } else { s.as_str() }).collect::<Vec<_>>().join("::");
    match &meta.args {
        Args::Word => {}
        Args::Value(lit) => {
            out.push('=');
            out.push_str(&lit.text);
        }
        Args::List(items) => {
            out.push('(');
            let rendered: Vec<String> = items
                .iter()
                .map(|item| match item {
                    Inner::Meta(m) => render(m),
                    Inner::Lit(l) => l.text.clone(),
                })
                .collect();
            out.push_str(&rendered.join(","));
            out.push(')');
        }
    }
    out
}

fn expand(attr: &Attr, build: Build<'_>, list: &mut List) {
    if let Some(meta) = &attr.meta {
        add(meta, attr.inner, (attr.range.start(), false), build, list);
    }
}

/// Adds what `meta` gives. It is at `start`, and `given` says whether a `cfg_attr` gives it.
fn add(meta: &Meta, inner: bool, (start, given): (TextSize, bool), build: Build<'_>, list: &mut List) {
    // `unsafe(a)` that a `cfg_attr` gives is the attribute `a` too.
    let meta = match meta.list() {
        Some([Inner::Meta(of)]) if meta.has_name("unsafe") => of,
        _ => meta,
    };
    if meta.has_name("cfg_attr") {
        list.entries.push(Entry::CfgAttrTrace { inner, start });
        let Some([predicate, attrs @ ..]) = meta.list() else { return };
        let Inner::Meta(predicate) = predicate else { return };
        let predicate = render(predicate);
        match build.gives(&predicate) {
            Some(true) => {
                for item in attrs.iter().filter_map(Inner::meta) {
                    add(item, inner, (item.range.start(), true), build, list);
                }
            }
            Some(false) => {}
            None => {
                list.docs_unknown |= attrs.iter().filter_map(Inner::meta).any(mentions_doc);
                list.by_build |= [false, true].iter().any(|&test| crate::cfg::holds_in(&predicate, test, build.on).is_some());
                attrs.iter().filter_map(Inner::meta).for_each(|item| add_undecided(item, build, list));
            }
        }
    } else if meta.has_name("cfg") {
        let predicate = meta.list().and_then(|items| match items {
            [Inner::Meta(predicate)] => Some(render(predicate)),
            _ => None,
        });
        if predicate.is_some_and(|p| (if given { build.gives(&p) } else { build.holds(&p) }) == Some(false)) {
            list.removed = true;
        } else {
            list.entries.push(Entry::CfgTrace { inner, start });
        }
    } else {
        let class = match empty_lines::kind(&render(meta)) {
            Kind::Kept => Class::Kept,
            Kind::Gone => Class::Gone,
            Kind::Unknown | Kind::When { .. } => Class::Unknown,
        };
        list.entries.push(Entry::Attr { inner, start, meta: meta.clone(), class });
    }
}

/// Keeps what `meta` may give, under a predicate that isn't settled: itself, or for a `cfg_attr` what is in it.
fn add_undecided(meta: &Meta, build: Build<'_>, list: &mut List) {
    if !meta.has_name("cfg_attr") {
        list.undecided.push((list.entries.len(), meta.clone()));
    } else if let Some([Inner::Meta(predicate), attrs @ ..]) = meta.list()
        && build.gives(&render(predicate)) != Some(false)
    {
        attrs.iter().filter_map(Inner::meta).for_each(|item| add_undecided(item, build, list));
    }
}

/// Does `meta` say `doc`, or a `cfg_attr` in it?
fn mentions_doc(meta: &Meta) -> bool {
    meta.has_name("doc") || (meta.has_name("cfg_attr") && meta.list().into_iter().flatten().filter_map(Inner::meta).any(mentions_doc))
}

/// Whether a `cfg` that doesn't hold in a clippy run, in a package with the features `on`, is on `node` or on what is around it.
pub(in crate::syntax) fn is_removed(node: &SyntaxNode, on: &Features) -> bool {
    node.ancestors().any(|n| {
        source::own_attrs(&n).any(|text| {
            text.strip_prefix("cfg(").and_then(|rest| rest.strip_suffix(')')).is_some_and(|p| crate::cfg::known_in(p, on) == Some(false))
        })
    })
}
