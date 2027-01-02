//! What the lints of this module ask of a whole file, read in one pass the first time one asks and kept for the file's
//! other questions, so that a question asked once per function or once per call costs nothing that grows with the file.

use super::super::bare;
use super::mentions::Indirect;
use super::unused_async::is_value_use;
use crate::trail::Trail;
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// A name that a `use` gives, as the path that it is of.
pub(super) struct Import {
    /// What the `use` is an item of: the file, a module's items or a body.
    pub(super) scope: SyntaxNode,
    pub(super) path: Trail,
    /// The `use` itself.
    pub(super) item: SyntaxNode,
}

#[derive(Default)]
pub(super) struct Facts {
    /// The names that something may use as a value (see `is_value_use`).
    pub(super) value_names: HashSet<String>,
    /// The ranges of the modules' items (and the file) that have a module of a file of their own inside, or a macro call that
    /// may write one.
    pub(super) out_of_line_scopes: HashSet<TextRange>,
    /// Where each of those modules and calls is.
    pub(super) out_of_line: Vec<TextRange>,
    /// Is there a module of a file of its own anywhere?
    pub(super) any_out_of_line: bool,
    /// The `enum`s with no variants.
    pub(super) empty_enums: HashSet<String>,
    /// The `struct`s, `enum`s, `union`s and aliases, by name.
    pub(super) declared: HashMap<String, Vec<SyntaxNode>>,
    /// The words of the `pub use`s, and of those among them that have a `*`.
    pub(super) pub_use_words: HashSet<String>,
    pub(super) glob_use_words: HashSet<String>,
    /// The `use`s, for [`Facts::imports`].
    uses: Vec<ast::Use>,
    /// See [`Facts::imports`].
    imports: OnceCell<HashMap<String, Vec<Import>>>,
    /// The bindings (at most two of each) by the start of the outermost function that has them, and name.
    pub(super) bindings: HashMap<(TextSize, String), Vec<ast::IdentPat>>,
    /// See [`Facts::indirect`].
    indirect: OnceCell<Indirect>,
    /// See [`Facts::is_always_a_value`].
    always_values: OnceCell<HashSet<String>>,
}

impl Facts {
    /// What the `use`s of the file give the name `name`, but for globs: read when a lint first asks for one.
    pub(super) fn imports(&self, name: &str) -> &[Import] {
        let read = || {
            let mut imports: HashMap<String, Vec<Import>> = HashMap::new();
            for u in &self.uses {
                let (Some(scope), Some(tree)) = (u.syntax().parent(), u.use_tree()) else { continue };
                for (_, path, name) in crate::unused_imports::leaves(&tree) {
                    if let Some(name) = name {
                        imports.entry(name).or_default().push(Import { scope: scope.clone(), path, item: u.syntax().clone() });
                    }
                }
            }
            imports
        };
        self.imports.get_or_init(read).get(name).map_or(&[], Vec::as_slice)
    }

    /// May `item`, which gives a name in `scope`, be left out of a build in which a glob `use` there gives the name instead? In the
    /// other builds the item hides what the glob gives.
    pub(super) fn a_glob_may_stand_in(&self, item: &SyntaxNode, scope: &SyntaxNode) -> bool {
        let a_glob = |u: &ast::Use| u.syntax().parent().as_ref() == Some(scope) && tokens(u.syntax()).any(|t| t.kind() == SyntaxKind::STAR);
        super::under::may_be_left_out(item) && self.uses.iter().any(a_glob)
    }

    /// Whether something in the file of `node`, whose facts these are, may use `name` as a value in every build: not only what a `cfg`
    /// or a `#[test]` may leave out. Asked only for a function that the file does name so.
    pub(super) fn is_always_a_value(&self, name: &str, node: &SyntaxNode) -> bool {
        let read = || {
            let mut names = HashSet::new();
            if let Some(root) = node.ancestors().last() {
                super::under::always_there(&root, &mut |t| {
                    if t.kind() == SyntaxKind::IDENT && is_value_use(t, bare(t.text())) {
                        names.insert(bare(t.text()).to_string());
                    }
                });
            }
            names
        };
        self.always_values.get_or_init(read).contains(name)
    }

    /// What the file of `node`, whose facts these are, names other than by a word: asked only for a function that nothing else
    /// keeps from being a finding.
    pub(super) fn indirect(&self, node: &SyntaxNode) -> &Indirect {
        self.indirect.get_or_init(|| node.ancestors().last().map_or_default(|root| Indirect::of(&root.text().to_string())))
    }
}

/// The facts of the trees that are asked about in turn, each by its root.
#[derive(Default)]
struct Kept {
    /// Those of the last tree that [`of`] read.
    last: Option<(SyntaxNode, Rc<Facts>)>,
    /// Those of a file that something in another tree is asked with.
    file: Option<File>,
}

/// The facts of a file, and those of the trees that are parsed apart from it: the arguments of its macros, and what its macros write.
struct File {
    root: SyntaxNode,
    facts: Rc<Facts>,
    apart: HashMap<SyntaxNode, Rc<Facts>>,
}

thread_local! {
    static KEPT: RefCell<Kept> = RefCell::default();
}

fn root_of(node: &SyntaxNode) -> SyntaxNode {
    node.ancestors().last().unwrap_or_else(|| node.clone())
}

/// The facts of the file that `node` is in.
pub(super) fn of(node: &SyntaxNode) -> Rc<Facts> {
    let root = root_of(node);
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        if let Some(file) = kept.file.as_ref().filter(|file| file.root == root) {
            return Rc::clone(&file.facts);
        }
        if let Some((_, facts)) = kept.last.as_ref().filter(|(known, _)| *known == root) {
            return Rc::clone(facts);
        }
        let facts = Rc::new(read(&root));
        kept.last = Some((root, Rc::clone(&facts)));
        facts
    })
}

/// [`of`] the file that `node` is in, whose facts stay while other trees are asked about, until another file's are asked for here.
pub(super) fn of_file(node: &SyntaxNode) -> Rc<Facts> {
    let facts = of(node);
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        let root = root_of(node);
        if kept.file.as_ref().is_none_or(|file| file.root != root) {
            kept.file = Some(File { root, facts: Rc::clone(&facts), apart: HashMap::new() });
        }
    });
    facts
}

/// The facts of the tree that `node` is in, which is parsed apart from the file: a macro's arguments, or what a call writes. `file` is a node of the
/// file's own tree.
pub(super) fn of_apart(node: &SyntaxNode, file: &SyntaxNode) -> Rc<Facts> {
    of_file(file);
    let root = root_of(node);
    KEPT.with(|kept| match &mut kept.borrow_mut().file {
        Some(file) => Rc::clone(file.apart.entry(root).or_insert_with_key(|root| Rc::new(read(root)))),
        None => Rc::new(read(&root)),
    })
}

/// The tokens of `node` that aren't space or comments.
fn tokens(node: &SyntaxNode) -> impl Iterator<Item = ra_ap_syntax::SyntaxToken> {
    crate::work::counted(node.descendants_with_tokens()).filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia())
}

/// Can the macro call `call` put a module of a file of its own in the place of an item, as far as its file tells? Not in a body,
/// where rustc refuses one without a `#[path]` (the outline tells of those), and not a `macro_rules!` of the file with no `mod` in it or its call (`plain`), or std's.
fn may_write_a_mod(call: &SyntaxNode, plain: &HashSet<String>) -> bool {
    let in_modules = call
        .ancestors()
        .skip(1)
        .all(|a| matches!(a.kind(), SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST | SyntaxKind::MODULE | SyntaxKind::MACRO_ITEMS));
    let name = || ast::MacroCall::cast(call.clone())?.path()?.segment()?.name_ref().map(|n| bare(n.text()).to_string());
    in_modules
        && !name().is_some_and(|n| (n == "thread_local" || plain.contains(&n)) && !tokens(call).any(|t| t.kind() == SyntaxKind::MOD_KW))
}

fn read(root: &SyntaxNode) -> Facts {
    let mut facts = Facts::default();
    // A `macro_rules!` that writes a `mod name;` puts it where a macro is called, after it.
    let mut rules_write_mods = false;
    // The macros of the file that can't write a `mod` that their call doesn't have.
    let mut plain: HashSet<String> = HashSet::new();
    let out_of_line = |facts: &mut Facts, n: &SyntaxNode| {
        facts.any_out_of_line = true;
        facts.out_of_line.push(n.text_range());
        facts.out_of_line_scopes.extend(n.ancestors().skip(1).map(|a| a.text_range()));
    };
    for element in crate::work::counted(root.descendants_with_tokens()) {
        match element {
            NodeOrToken::Token(t) => {
                if t.kind() == SyntaxKind::IDENT && is_value_use(&t, bare(t.text())) {
                    facts.value_names.insert(bare(t.text()).to_string());
                }
            }
            NodeOrToken::Node(n) => match n.kind() {
                SyntaxKind::MODULE if ast::Module::cast(n.clone()).is_some_and(|m| m.item_list().is_none()) => out_of_line(&mut facts, &n),
                // `cfg_if! { mod unix; }` loads a file too.
                SyntaxKind::MACRO_CALL if rules_write_mods || !crate::outline::out_of_line_mods(&n).is_empty() => {
                    out_of_line(&mut facts, &n);
                }
                // Another macro in the place of an item may be one of another file that writes a `mod $name;`.
                SyntaxKind::MACRO_CALL if may_write_a_mod(&n, &plain) => {
                    facts.out_of_line_scopes.extend(n.ancestors().skip(1).map(|a| a.text_range()));
                    facts.out_of_line.push(n.text_range());
                }
                SyntaxKind::MACRO_RULES => {
                    rules_write_mods |= !crate::outline::out_of_line_mods(&n).is_empty();
                    if let Some(name) = ast::MacroRules::cast(n.clone()).and_then(|m| m.name()) {
                        let name = bare(name.text()).to_string();
                        // `mod` and the call of another macro: what this writes isn't all here.
                        if tokens(&n).skip(3).any(|t| matches!(t.kind(), SyntaxKind::MOD_KW | SyntaxKind::BANG)) {
                            plain.remove(&name);
                        } else {
                            plain.insert(name);
                        }
                    }
                }
                SyntaxKind::ENUM => {
                    if let Some(e) = ast::Enum::cast(n.clone()).filter(|e| e.variant_list().is_none_or(|l| l.variants().next().is_none())) {
                        facts.empty_enums.extend(e.name().map(|n| bare(n.text()).to_string()));
                    }
                    declare(&mut facts, &n);
                }
                SyntaxKind::STRUCT | SyntaxKind::UNION | SyntaxKind::TYPE_ALIAS => declare(&mut facts, &n),
                SyntaxKind::USE => {
                    facts.uses.extend(ast::Use::cast(n.clone()));
                    if let Some(u) =
                        ast::Use::cast(n.clone()).filter(|u| u.visibility().is_some_and(|v| v.syntax().children().next().is_none()))
                    {
                        let words: Vec<_> = u
                            .syntax()
                            .descendants_with_tokens()
                            .filter_map(NodeOrToken::into_token)
                            .filter(|t| matches!(t.kind(), SyntaxKind::IDENT | SyntaxKind::STAR))
                            .collect();
                        let glob = words.iter().any(|t| t.kind() == SyntaxKind::STAR);
                        for w in words.iter().filter(|t| t.kind() == SyntaxKind::IDENT) {
                            facts.pub_use_words.insert(w.text().to_string());
                            if glob {
                                facts.glob_use_words.insert(w.text().to_string());
                            }
                        }
                    }
                }
                SyntaxKind::IDENT_PAT => {
                    let outer = n.ancestors().filter(|a| a.kind() == SyntaxKind::FN).last();
                    if let (Some(pat), Some(outer)) = (ast::IdentPat::cast(n.clone()), outer) {
                        let key = (outer.text_range().start(), pat.name().map_or_default(|n| bare(n.text()).to_string()));
                        let list = facts.bindings.entry(key).or_default();
                        if list.len() < 2 {
                            list.push(pat);
                        }
                    }
                }
                _ => {}
            },
        }
    }
    facts
}

fn declare(facts: &mut Facts, node: &SyntaxNode) {
    if let Some(name) = ast::AnyHasName::cast(node.clone()).and_then(|d| d.name()) {
        facts.declared.entry(bare(name.text()).to_string()).or_default().push(node.clone());
    }
}
