//! The nodes of some kinds in a tree, found in its green tree: the one walk over a file, which feeds each family of lints the
//! kinds that it says it is for ([`super::FAMILIES`]), and the walks of a lint that reads a file once for what it needs of it.

use crate::work::step;
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};
use std::ops::Deref;

type Green = <GreenNode as Deref>::Target;

/// A node that the walk is in.
struct Open<'a> {
    green: &'a Green,
    /// Its place among its parent's children, and where it starts.
    index: usize,
    start: TextSize,
    /// The child to look at next, and where that starts.
    next: usize,
    at: TextSize,
    /// Itself, once it or a node in it was wanted.
    node: Option<SyntaxNode>,
}

/// The nodes in `root`, itself among them, of a kind that `wants` wants, each before those in it. A `SyntaxNode` is an
/// allocation and most nodes of a file are of kinds that no lint is for (names, paths, lists), so one is made only of a node
/// that is wanted, and of those around it.
pub(crate) fn nodes<'a>(root: &'a SyntaxNode, wants: impl Fn(SyntaxKind) -> bool + 'a) -> impl Iterator<Item = SyntaxNode> + 'a {
    let wants = move |green: &Green| wants(SyntaxKind::from(green.kind().0));
    let start = root.text_range().start();
    let mut open = vec![Open { green: root.green(), index: 0, start, next: 0, at: start, node: Some(root.clone()) }];
    let mut first = wants(root.green()).then(|| root.clone());
    std::iter::from_fn(move || {
        if let Some(root) = first.take() {
            return Some(root);
        }
        while let Some(inner) = open.last_mut() {
            let Some(child) = inner.green.children().nth(inner.next) else {
                open.pop();
                continue;
            };
            let (index, start) = (inner.next, inner.at);
            inner.next += 1;
            inner.at += child.text_len();
            let NodeOrToken::Node(green) = child else { continue };
            step(1);
            open.push(Open { green, index, start, next: 0, at: start, node: None });
            if wants(green) {
                return made(&mut open);
            }
        }
        None
    })
}

/// The innermost of `open`, made with those around it that aren't yet.
fn made(open: &mut [Open<'_>]) -> Option<SyntaxNode> {
    let from = open.iter().rposition(|o| o.node.is_some())?;
    let mut node = open[from].node.clone()?;
    for inner in &mut open[from + 1..] {
        let found = node.child_or_token_at_range(TextRange::at(inner.start, inner.green.text_len())).and_then(NodeOrToken::into_node);
        // An empty node is where the nodes beside it are too: only its index says which it is.
        node = found.filter(|n| n.index() == inner.index).or_else(|| node.children().find(|n| n.index() == inner.index))?;
        inner.node = Some(node.clone());
    }
    Some(node)
}

#[cfg(not(test))]
pub(super) fn every_kind() -> bool {
    false
}

#[cfg(test)]
pub(super) use tests::every_kind;

#[cfg(test)]
mod tests {
    use super::nodes;
    use crate::{Config, Level, Lint, lint_source};
    use ra_ap_syntax::{Edition, SourceFile, SyntaxKind, SyntaxNode};
    use std::cell::Cell;
    use std::path::{Path, PathBuf};

    thread_local! {
        static EVERY_KIND: Cell<bool> = const { Cell::new(false) };
    }

    /// Whether the test that runs here wants every family that picks its own nodes to see all of them.
    pub(in crate::syntax) fn every_kind() -> bool {
        EVERY_KIND.get()
    }

    /// The Rust files of the repository in `dirs`.
    fn texts(dirs: &[&str]) -> Vec<(PathBuf, String)> {
        let mut dirs: Vec<PathBuf> = dirs.iter().map(|dir| Path::new(env!("CARGO_MANIFEST_DIR")).join(dir)).collect();
        let mut out = Vec::new();
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_str().unwrap();
                if path.is_dir() {
                    dirs.push(path);
                } else if name.strip_suffix(".txt").unwrap_or(name).strip_suffix(".rs").is_some() {
                    let text = std::fs::read_to_string(&path).unwrap();
                    out.push((path, text));
                }
            }
        }
        assert!(out.len() > 100, "{} files", out.len());
        out
    }

    fn tree(text: &str) -> SyntaxNode {
        use ra_ap_syntax::AstNode;
        SourceFile::parse(text, Edition::Edition2024).tree().syntax().clone()
    }

    #[test]
    fn it_gives_the_descendants_of_the_kinds_that_are_wanted() {
        let odd =
            ["", " ", "fn", "fn f(", "fn f() { a. }", "impl {} }", "é fn é() { \"é\" }\n\n// é", "struct S<'a, T: >(,);", "fn f() { ; ; }"];
        for text in texts(&["fixtures", "src"]).iter().map(|(_, text)| text.as_str()).chain(odd) {
            let root = tree(text);
            let all: Vec<SyntaxNode> = root.descendants().collect();
            assert!(nodes(&root, |_| true).eq(all.iter().cloned()), "every kind is wanted:\n{text}");
            let some = |kind| matches!(kind, SyntaxKind::NAME_REF | SyntaxKind::PARAM_LIST | SyntaxKind::LITERAL);
            assert!(nodes(&root, some).eq(all.iter().filter(|n| some(n.kind())).cloned()), "some kinds:\n{text}");
        }
    }

    #[test]
    fn it_stays_in_the_node_it_is_given() {
        let root = tree("mod a { fn b() {} }\nfn c() {}\n");
        let module = root.first_child().unwrap();
        assert!(nodes(&module, |_| true).eq(module.descendants()));
    }

    /// How many tests the fixtures are dealt to: nextest runs them side by side. One test for all of them grew with each
    /// fixture, to 29.6 s of its 30 s on a slow runner of CI (2026-12-30, run 52786043248).
    const SHARDS: usize = 4;

    /// What a shard's part of the fixtures finds is the same when every family sees every kind.
    fn finds_the_same_on_every_kind(shard: usize) {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        let mut files = texts(&["fixtures"]);
        // A file costs about its length: dealt in that order, the shards take about as long.
        files.sort_by(|(a, x), (b, y)| y.len().cmp(&x.len()).then_with(|| a.cmp(b)));
        let mut found = 0;
        for (path, text) in files.iter().skip(shard).step_by(SHARDS) {
            let fed = lint_source(text, &config);
            EVERY_KIND.set(true);
            let everywhere = lint_source(text, &config);
            EVERY_KIND.set(false);
            assert_eq!(fed, everywhere, "{}", path.display());
            found += fed.len();
        }
        assert!(found > 2000, "{found} findings");
    }

    /// One test per shard, and the list of the shards there are tests for.
    macro_rules! shards {
        ($($name:ident = $shard:literal,)*) => {
            /// A kind that a family looks at and doesn't declare is a lint that never fires, and says nothing of it.
            mod a_family_finds_nothing_on_the_kinds_it_does_not_declare {
                $(#[test]
                fn $name() {
                    super::finds_the_same_on_every_kind($shard);
                })*

                #[test]
                fn every_shard_has_a_test() {
                    assert!([$($shard),*].into_iter().eq(0..super::SHARDS));
                }
            }
        };
    }

    shards! {
        shard_0 = 0,
        shard_1 = 1,
        shard_2 = 2,
        shard_3 = 3,
    }
}
