//! `deprecated`: a use of an item of the crate that has `#[deprecated]`, or is in one that has it, ported from rustc 1.100.1's
//! `middle/stability.rs`.
//!
//! rustc asks of each path what it names. Here the crate's pass does, and only of a crate with such an attribute: it gathers the names
//! that the attribute is about, parses the files that have one of them, and follows each path with such a name through the scopes
//! around it, the crate's modules and their imports ([`Names`]). A path that may name something else gives no finding, which [`GAP`]
//! lists.
//!
//! An item in a deprecated one is deprecated too, but not for what is in the same one.

use crate::cfg::MaybeSet;
use crate::expansion::rules::{BEFORE, body, expressions};
use crate::gated::{in_modules, levels_of};
use crate::krate::Crate;
use crate::metavars::walk::{IN_PLACE, called};
use crate::names::Names;
use crate::outline::{At, Item, Meta, after_lines, attrs_between, attrs_of, metas};
use crate::source::{LineIndex, head_start};
use crate::syntax::scope::{declares_parameter, segments};
use crate::texts::Texts;
use crate::trail::{Before, Trail};
use crate::{Config, Finding, Lint, nesting};
use ra_ap_syntax::ast::{self, HasGenericArgs, HasName};
use ra_ap_syntax::{AstNode, AstToken, NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(crate) const GAP: &str = "an item of another crate, std's and those of the workspace too; a method that is called on a value (`a.b()`) and a field that is read of one (`a.b`), \
     which need its type; a macro; an attribute that a `cfg_attr` gives; an associated type that a trait has from another (`impl Below<Of = u8>`), and a member of an `impl dyn Trait`; an item in a function's body, and a name that a glob there may give; a use that a macro writes or gets as \
     its argument, but for std's that evaluate it in place, and the width of a format (`{:A$}`); a function whose name the body around the call gives to a variable too; a method \
     of a trait by the name of a type, `Self` in its `impl` or a parameter (`T::method`); a member of an `impl` for some arguments of a type alone, or under a `cfg`; a name that is another item under another `cfg`, \
     or that a macro of its module may write in place of a glob's; a deprecated `#[default]` variant that a derive uses; the arguments of another crate's macro with the name of one of std's, by `#[macro_use]` or a glob, are taken for std's; and a member of an `impl` with bounds that the type \
     doesn't meet, where a trait has one of the same name, is taken for the deprecated one";

/// How many imports, type aliases and macro calls in each other's arguments are followed.
const DEEPEST: usize = 8;

/// Whether something in `file`, the parse of `text`, has a `#[deprecated]`. The outline keeps it, so that a run with a cache parses none of
/// the files of a crate that has none.
pub(crate) fn deprecates(text: &str, file: &SyntaxNode) -> bool {
    let may = text
        .match_indices("deprecated")
        .any(|(at, word)| text[..at].trim_end().ends_with('[') && text[at + word.len()..].trim_start().starts_with([']', '(', '=']));
    may && file.descendants().filter(|n| n.kind() == SyntaxKind::ATTR).any(|attr| {
        let meta = ast::Attr::cast(attr).and_then(|a| a.meta());
        meta.is_some_and(|meta| meta.syntax().first_token().is_some_and(|t| t.text() == "deprecated"))
    })
}

/// The names of [`IN_PLACE`] that a `macro_rules!` in `text` has: a scan, as one in a comment only keeps something from being a finding.
pub(crate) fn own_macros(text: &str) -> Vec<String> {
    let names = text.match_indices("macro_rules").filter_map(|(at, word)| {
        let name = after_lines(after_lines(&text[at + word.len()..]).strip_prefix('!')?);
        let name = bare(name);
        IN_PLACE
            .iter()
            .find(|own| name.strip_prefix(**own).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')))
    });
    let mut names: Vec<String> = names.map(ToString::to_string).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// The names of [`IN_PLACE`] that a `use` in `file` gives to something else than std's macro.
fn imported_macros(file: &SyntaxNode) -> impl Iterator<Item = String> {
    let leaves = file.descendants().filter_map(ast::UseTree::cast).filter_map(|tree| Leaf::of(&tree));
    let taken = leaves.filter(|leaf| {
        let is_std_s = matches!(leaf.path.iter().find(|name| !name.is_empty()).map(String::as_str), Some("alloc" | "core" | "std"));
        !(is_std_s && leaf.path.last() == leaf.name.as_ref())
    });
    taken.filter_map(|leaf| leaf.name).filter(|name| IN_PLACE.contains(&name.as_str()))
}

/// `r#type` is the name `type`.
fn bare(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

/// What an item is deprecated by.
#[derive(Clone)]
enum Said {
    Nothing,
    /// The item with the attribute, and its note.
    Deprecated(SyntaxNode, Option<String>),
    /// An attribute that only some builds have.
    Unsure,
}

/// The note of `#[deprecated = ".."]` and `#[deprecated(note = "..")]`.
fn note(meta: &ast::Meta) -> Option<String> {
    let mut key = None;
    for token in meta.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token) {
        match token.kind() {
            SyntaxKind::IDENT => key = Some(token.text().to_string()),
            SyntaxKind::STRING if matches!(key.as_deref(), Some("note" | "deprecated")) => {
                return ast::String::cast(token)?.value().ok().map(Cow::into_owned);
            }
            _ => {}
        }
    }
    None
}

/// What the attributes of `node` itself say.
fn said_by(node: &SyntaxNode, may: &MaybeSet) -> Said {
    for meta in metas(node, may) {
        let Meta::Attr(when, meta) = meta else { continue };
        if meta.syntax().first_token().is_some_and(|t| t.text() == "deprecated") {
            return if when.is_some() { Said::Unsure } else { Said::Deprecated(node.clone(), note(&meta)) };
        }
    }
    Said::Nothing
}

/// Is a node of this kind, a field or a variant, no item of its own to rustc?
fn is_a_part(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::VARIANT | SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD)
}

/// Is a node of this kind something that `#[deprecated]` is about, with what is in it?
fn is_a_definition(kind: SyntaxKind) -> bool {
    is_a_part(kind)
        || matches!(
            kind,
            SyntaxKind::CONST
                | SyntaxKind::ENUM
                | SyntaxKind::FN
                | SyntaxKind::IMPL
                | SyntaxKind::MODULE
                | SyntaxKind::SOURCE_FILE
                | SyntaxKind::STATIC
                | SyntaxKind::STRUCT
                | SyntaxKind::TRAIT
                | SyntaxKind::TYPE_ALIAS
                | SyntaxKind::UNION
        )
}

/// The name that `node` defines.
fn name_of(node: &SyntaxNode) -> Option<String> {
    ast::AnyHasName::cast(node.clone())?.name().map(|n| bare(n.text()).to_string())
}

/// The names of what is defined in `node`, itself too.
fn names_in(node: &SyntaxNode, out: &mut HashSet<String>) {
    let names = node.descendants().filter(|n| n.kind() == SyntaxKind::NAME);
    out.extend(names.filter(|n| n.parent().is_some_and(|p| is_a_definition(p.kind()))).map(|n| bare(&n.text().to_string()).to_string()));
}

/// A name as rustc prints it.
fn printed(name: &str, year: u16) -> Cow<'_, str> {
    let is_a_keyword = SyntaxKind::from_keyword(name, nesting::edition(year)).is_some();
    if is_a_keyword && !matches!(name, "crate" | "self" | "super" | "Self") { format!("r#{name}").into() } else { name.into() }
}

struct File<'k> {
    path: &'k Path,
    text: String,
    tree: SyntaxNode,
    lines: LineIndex,
}

/// The items of a module.
struct Container<'k> {
    file: Rc<File<'k>>,
    /// Those that a name may be of, those in an `extern` block too.
    items: HashMap<String, Vec<SyntaxNode>>,
    /// Its `mod`s, by the place that the outline has.
    mods: HashMap<At, SyntaxNode>,
    /// The module that each of them is, when it is one.
    children: HashMap<At, usize>,
}

/// Something that a path names, and the module it is in.
#[derive(Clone, PartialEq, Eq)]
struct Definition {
    node: SyntaxNode,
    module: usize,
}

/// The items and the imports in a block.
#[derive(Default)]
struct Block {
    names: HashSet<String>,
    imports: HashMap<String, Trail>,
    has_a_glob: bool,
}

/// A piece of code: a file, or an argument of a macro's call, parsed by itself.
struct Code<'c> {
    text: &'c str,
    /// Where it is in the file: what to add to its places, and to take.
    add: usize,
    take: usize,
    /// The call that it is an argument of, and the code of that.
    around: Option<(&'c Code<'c>, &'c SyntaxNode)>,
    /// The module of the file.
    root: usize,
    depth: usize,
}

/// The member of an inherent `impl`, with that and its module.
type Member = (SyntaxNode, SyntaxNode, usize);

/// A path that goes through an alias or `Self`, or not: what it names, and the type before its last name.
struct Followed {
    /// What the last name is.
    last: Option<Definition>,
    /// The type or alias that the names before it are.
    before: Option<Definition>,
}

struct Reader<'c, 'k> {
    krate: &'c Crate<'k>,
    config: &'c Config,
    read: &'c dyn Fn(&Path) -> Option<String>,
    names: OnceCell<Names<'c, 'k>>,
    /// The modules that are a file.
    roots: HashSet<usize>,
    /// Where the `mod` of each module is: the module it is in, and its place there.
    declared: HashMap<usize, (usize, At)>,
    files: RefCell<HashMap<&'k Path, Option<Rc<File<'k>>>>>,
    containers: RefCell<HashMap<usize, Option<Rc<Container<'k>>>>>,
    said: RefCell<HashMap<SyntaxNode, Said>>,
    blocks: RefCell<HashMap<SyntaxNode, Rc<Block>>>,
    /// The variables of an item's body, or of an argument.
    variables: RefCell<HashMap<SyntaxNode, Rc<HashSet<String>>>>,
    /// The deprecated members of `impl`s, by name.
    members: HashMap<String, Vec<Member>>,
    /// What the names in the attribute's items are, and those that imports give them.
    wanted: HashSet<String>,
    /// The names of std's macros that the files read so far import something else by.
    imported: RefCell<HashSet<String>>,
    out: Vec<(PathBuf, Finding)>,
}

/// Every finding of the crate.
pub(crate) fn check(krate: &Crate<'_>, config: &Config, texts: &Texts<'_>, out: &mut Vec<(PathBuf, Finding)>) {
    if krate.deprecating.is_empty() || !config.on.has(Lint::Deprecated) {
        return;
    }
    let read = |path: &Path| texts.read(path).map(Cow::into_owned);
    let mut reader = Reader::new(krate, config, &read);
    reader.gather();
    if reader.wanted.is_empty() {
        return;
    }
    let mut roots: Vec<usize> = reader.roots.iter().copied().collect();
    roots.sort_unstable();
    for root in roots {
        let file = krate.modules[root].file;
        if !krate.deprecating.contains(file) && !texts.read(file).is_some_and(|text| reader.is_named_in(&text)) {
            continue;
        }
        let Some(file) = reader.file(file) else { continue };
        reader.walk(&file.tree, &Code { text: &file.text, add: 0, take: 0, around: None, root, depth: 0 });
    }
    out.append(&mut reader.out);
}

impl<'c, 'k> Reader<'c, 'k> {
    fn new(krate: &'c Crate<'k>, config: &'c Config, read: &'c dyn Fn(&Path) -> Option<String>) -> Reader<'c, 'k> {
        let mut declared = HashMap::new();
        for (m, module) in krate.modules.iter().enumerate() {
            for (item, children) in &module.children {
                if let Item::Mod(found) = &module.items[*item] {
                    declared.extend(children.iter().map(|&child| (child, (m, found.head))));
                }
            }
        }
        Reader {
            krate,
            config,
            read,
            names: OnceCell::new(),
            roots: krate.loads.iter().map(|l| l.module).chain([0]).collect(),
            declared,
            files: RefCell::default(),
            containers: RefCell::default(),
            said: RefCell::default(),
            blocks: RefCell::default(),
            variables: RefCell::default(),
            members: HashMap::new(),
            wanted: HashSet::new(),
            imported: RefCell::default(),
            out: Vec::new(),
        }
    }

    /// Find what is deprecated, and its names.
    fn gather(&mut self) {
        let mut wanted = HashSet::new();
        for root in self.roots.clone() {
            let path = self.krate.modules[root].file;
            let Some(file) = Some(path).filter(|p| self.krate.deprecating.contains(p)).and_then(|p| self.file(p)) else { continue };
            for node in file.tree.descendants().filter(|n| is_a_definition(n.kind())) {
                if !matches!(self.said(&node), Said::Deprecated(..)) {
                    continue;
                }
                names_in(&node, &mut wanted);
                if is_a_part(node.kind()) {
                    // A pattern has the name of what the field is in, and may have none of the field.
                    wanted.extend(node.ancestors().skip(1).take_while(|a| a.kind() != SyntaxKind::SOURCE_FILE).find_map(|a| name_of(&a)));
                }
                let module = match node.kind() {
                    SyntaxKind::SOURCE_FILE => Some(root),
                    SyntaxKind::MODULE => {
                        let list = ast::Module::cast(node.clone()).and_then(|m| m.item_list());
                        let inside = list.and_then(|list| self.module_of(list.syntax(), root));
                        inside.or_else(|| self.file_module(&node, root))
                    }
                    _ => None,
                };
                if let Some(module) = module {
                    // The files in it.
                    for inner in (module..self.krate.modules[module].end).filter(|m| self.roots.contains(m)) {
                        if let Some(file) = self.file(self.krate.modules[inner].file) {
                            names_in(&file.tree, &mut wanted);
                        }
                    }
                }
                self.members_of(&node, root);
            }
        }
        // An import or a type alias gives another name, at any distance.
        let uses = || {
            self.krate.modules.iter().flat_map(|m| m.items).filter_map(|item| match item {
                Item::Use(u) => u.name.as_ref().zip(u.path.last()),
                _ => None,
            })
        };
        loop {
            let more: Vec<_> = uses().filter(|(name, last)| wanted.contains(*last) && !wanted.contains(*name)).collect();
            if more.is_empty() {
                break;
            }
            wanted.extend(more.into_iter().map(|(name, _)| name.clone()));
        }
        self.wanted = wanted;
    }

    /// The module that the `mod name;` `node` in the file of `root` loads.
    fn file_module(&self, node: &SyntaxNode, root: usize) -> Option<usize> {
        let parent = self.container(self.module_of(&node.parent()?, root)?)?;
        parent.children.get(&at(&parent.file, head_start(node))).copied()
    }

    /// Keep the members of an inherent `impl` that `node`, which is deprecated, is or has.
    fn members_of(&mut self, node: &SyntaxNode, root: usize) {
        let (imp, members): (SyntaxNode, Vec<SyntaxNode>) = if let Some(imp) = ast::Impl::cast(node.clone()) {
            let list = imp.assoc_item_list();
            (node.clone(), list.into_iter().flat_map(|l| l.assoc_items()).map(|i| i.syntax().clone()).collect())
        } else if let Some(imp) = node.parent().and_then(|list| list.parent()).filter(|p| p.kind() == SyntaxKind::IMPL) {
            (imp, vec![node.clone()])
        } else {
            return;
        };
        let is_inherent = ast::Impl::cast(imp.clone()).is_some_and(|i| i.trait_().is_none());
        let Some(module) = self.module_of(&imp, root).filter(|_| is_inherent) else { return };
        let may = &self.krate.may_be_set;
        let is_sure = |node: &SyntaxNode| attrs_of(metas(node, may), may).is_some_and(|attrs| attrs.cfg.is_empty());
        for member in members.into_iter().filter(|m| is_sure(m) && is_sure(&imp)) {
            let Some(name) = name_of(&member) else { continue };
            let same = self.members.entry(name).or_default();
            // A member of a deprecated `impl` that has the attribute itself comes by both, and a file may be two modules.
            if !same.iter().any(|(known, ..)| *known == member) {
                same.push((member, imp.clone(), module));
            }
        }
    }

    /// Whether `text` has one of the names that are asked for, as a word.
    fn is_named_in(&self, text: &str) -> bool {
        text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| self.wanted.contains(word))
    }

    fn file(&self, path: &'k Path) -> Option<Rc<File<'k>>> {
        if let Some(known) = self.files.borrow().get(path) {
            return known.clone();
        }
        let read = || {
            let text = (self.read)(path)?;
            let tree = nesting::tree_in(&text, self.config.edition)?.syntax().clone();
            Some(Rc::new(File { path, lines: LineIndex::new(&text), text, tree }))
        };
        let file = read();
        if let Some(file) = &file {
            self.imported.borrow_mut().extend(imported_macros(&file.tree));
        }
        self.files.borrow_mut().insert(path, file.clone());
        file
    }

    /// The items of the module `m`; `None` for a block.
    fn container(&self, m: usize) -> Option<Rc<Container<'k>>> {
        if let Some(known) = self.containers.borrow().get(&m) {
            return known.clone();
        }
        let found = self.read_container(m).map(Rc::new);
        self.containers.borrow_mut().insert(m, found.clone());
        found
    }

    fn read_container(&self, m: usize) -> Option<Container<'k>> {
        let (file, node) = if self.roots.contains(&m) {
            let file = self.file(self.krate.modules[m].file)?;
            let node = file.tree.clone();
            (file, node)
        } else {
            let (parent, head) = self.declared.get(&m)?;
            let parent = self.container(*parent)?;
            let module = ast::Module::cast(parent.mods.get(head)?.clone())?;
            (parent.file.clone(), module.item_list()?.syntax().clone())
        };
        let (mut items, mut mods): (HashMap<String, Vec<SyntaxNode>>, _) = (HashMap::new(), HashMap::new());
        for child in node.children() {
            if child.kind() == SyntaxKind::MODULE {
                mods.insert(at(&file, head_start(&child)), child.clone());
            }
            if let Some(block) = ast::ExternBlock::cast(child.clone()) {
                for item in block.extern_item_list().into_iter().flat_map(|l| l.extern_items()) {
                    if let Some(name) = name_of(item.syntax()) {
                        items.entry(name).or_default().push(item.syntax().clone());
                    }
                }
            } else if is_a_definition(child.kind())
                && let Some(name) = name_of(&child)
            {
                items.entry(name).or_default().push(child);
            }
        }
        let module = &self.krate.modules[m];
        let children = module.children.iter().filter_map(|(item, children)| match (&module.items[*item], children.as_slice()) {
            (Item::Mod(found), [child]) => Some((found.head, *child)),
            _ => None,
        });
        Some(Container { file, items, mods, children: children.collect() })
    }

    fn names(&self) -> &Names<'c, 'k> {
        self.names.get_or_init(|| Names::new(self.krate))
    }

    /// The innermost module around `node`, a node of the file that the module `root` is, or `None` when a function has it.
    fn module_of(&self, node: &SyntaxNode, root: usize) -> Option<usize> {
        let mut around: Vec<SyntaxNode> = node.ancestors().skip(1).filter(|a| a.kind() == SyntaxKind::MODULE).collect();
        around.reverse();
        if around.last().is_some_and(|innermost| !in_modules(innermost)) {
            return None;
        }
        around.into_iter().try_fold(root, |m, module| {
            let container = self.container(m)?;
            container.children.get(&at(&container.file, head_start(&module))).copied()
        })
    }

    /// The module that is the file of `m`.
    fn root_of(&self, mut m: usize) -> usize {
        while !self.roots.contains(&m) {
            let Some(parent) = self.krate.modules[m].parent else { break };
            m = parent;
        }
        m
    }

    fn said(&self, node: &SyntaxNode) -> Said {
        if let Some(known) = self.said.borrow().get(node) {
            return known.clone();
        }
        let said = said_by(node, &self.krate.may_be_set);
        self.said.borrow_mut().insert(node.clone(), said.clone());
        said
    }

    /// What the innermost attribute on one of `around`, or on a module around the file of `root`, says.
    fn deprecation(&self, around: impl Iterator<Item = SyntaxNode>, mut root: usize) -> Said {
        for node in around.filter(|n| is_a_definition(n.kind())) {
            match self.said(&node) {
                Said::Nothing => {}
                said => return said,
            }
        }
        // The `mod` of each file on the way up, and what that is in.
        while let Some((parent, head)) = self.declared.get(&root) {
            let Some(declaration) = self.container(*parent).and_then(|c| c.mods.get(head).cloned()) else { return Said::Unsure };
            for node in declaration.ancestors().filter(|n| is_a_definition(n.kind())) {
                match self.said(&node) {
                    Said::Nothing => {}
                    said => return said,
                }
            }
            root = self.root_of(*parent);
        }
        Said::Nothing
    }

    // --- What a path names ---

    /// The item at a place of the crate's outline, when one node alone is it.
    fn node_at(&self, (m, i): (usize, usize)) -> Option<Definition> {
        let (name, kinds): (_, &[SyntaxKind]) = match &self.krate.modules[m].items[i] {
            Item::Mod(found) => {
                let node = self.container(m)?.mods.get(&found.head)?.clone();
                return Some(Definition { node, module: m });
            }
            Item::Fn { name, .. } => (name, &[SyntaxKind::FN]),
            Item::Trait { name, .. } => (name, &[SyntaxKind::TRAIT]),
            Item::Type { name, .. } => (name, &[SyntaxKind::ENUM, SyntaxKind::STRUCT, SyntaxKind::TYPE_ALIAS, SyntaxKind::UNION]),
            Item::Value { name, .. } => (name, &[SyntaxKind::CONST, SyntaxKind::FN, SyntaxKind::STATIC, SyntaxKind::STRUCT]),
            _ => return None,
        };
        let container = self.container(m)?;
        let found = container.items.get(name)?.iter().filter(|n| kinds.contains(&n.kind()));
        let may = &self.krate.may_be_set;
        let node = one(found.filter(|n| attrs_of(metas(n, may), may).is_some()))?.clone();
        Some(Definition { node, module: m })
    }

    /// What `path` names from the module `m`, through imports and into enums and traits.
    fn find(&self, m: usize, path: &[String], value: bool, import: bool, depth: usize) -> Option<Definition> {
        if let Some(place) = self.names().only(m, path, value, import) {
            return self.node_at(place);
        }
        if depth >= DEEPEST {
            return None;
        }
        if let [name] = path {
            // An import of a variant leads to nothing that the outline has.
            let uses = self.krate.modules[m].items.iter().filter_map(|item| if let Item::Use(u) = item { Some(u) } else { None });
            let u = one(uses.filter(|u| u.name.as_ref() == Some(name)))?;
            return self
                .find(m, &u.path.iter().cloned().collect::<Vec<_>>(), value, true, depth + 1)
                .filter(|d| d.node.kind() == SyntaxKind::VARIANT);
        }
        let (last, before) = path.split_last()?;
        let of = self.find(m, before, false, import, depth + 1)?;
        Self::inside(&of, last)
    }

    /// The variant or the trait's item `name` of `of`.
    fn inside(of: &Definition, name: &str) -> Option<Definition> {
        let list: Vec<SyntaxNode> = match of.node.kind() {
            SyntaxKind::ENUM => variants(&of.node),
            SyntaxKind::TRAIT => {
                let list = ast::Trait::cast(of.node.clone())?.assoc_item_list()?;
                list.assoc_items().map(|i| i.syntax().clone()).collect()
            }
            _ => return None,
        };
        let node = one(list.into_iter().filter(|n| name_of(n).as_deref() == Some(name)))?;
        Some(Definition { node, module: of.module })
    }

    /// What `path` names, from the innermost of `around`, which are in the file of `root`: the scopes of its blocks first, then its module.
    fn scoped(&self, around: &[SyntaxNode], root: usize, path: &[String], value: bool, import: bool) -> Option<Definition> {
        let mut path = Cow::Borrowed(path);
        for node in around {
            let goes_by_module = matches!(path.first()?.as_str(), "" | "crate" | "self" | "super");
            match node.kind() {
                SyntaxKind::MODULE | SyntaxKind::SOURCE_FILE => break,
                _ if goes_by_module => {}
                SyntaxKind::STMT_LIST => {
                    let block = self.block(node);
                    if let Some(leads) = block.imports.get(&path[0]) {
                        let next = leads.first()?;
                        // One that the block has something for itself isn't followed.
                        if *next != path[0] && (block.names.contains(next) || block.imports.contains_key(next)) {
                            return None;
                        }
                        path = Cow::Owned(leads.iter().chain(&path[1..]).cloned().collect());
                    } else if block.has_a_glob || block.names.contains(&path[0]) {
                        return None;
                    }
                }
                _ if declares_parameter(node, &path[0]) => return None,
                _ => {}
            }
        }
        let m = match around.iter().find(|n| matches!(n.kind(), SyntaxKind::MODULE | SyntaxKind::SOURCE_FILE))? {
            module if module.kind() == SyntaxKind::MODULE => {
                self.module_of(ast::Module::cast(module.clone())?.item_list()?.syntax(), root)?
            }
            _ => root,
        };
        self.find(m, &path, value, import, 0)
    }

    /// The names that the block `list` has: its items', its imports', and what a macro that is called there gets.
    fn block(&self, list: &SyntaxNode) -> Rc<Block> {
        if let Some(known) = self.blocks.borrow().get(list) {
            return known.clone();
        }
        let (mut block, mut before) = (Block::default(), Before::default());
        for child in list.children() {
            if let Some(u) = ast::Use::cast(child.clone()) {
                for tree in u.syntax().descendants().filter_map(ast::UseTree::cast).filter(|t| t.use_tree_list().is_none()) {
                    let Some(Leaf { path, name, .. }) = Leaf::of(&tree) else { continue };
                    match name {
                        None => block.has_a_glob = true,
                        Some(name) if block.imports.contains_key(&name) => _ = block.names.insert(name),
                        Some(name) => _ = block.imports.insert(name, before.but_last(path)),
                    }
                }
                continue;
            }
            if let Some(name) = name_of(&child) {
                block.names.insert(name);
            }
            let call = if child.kind() == SyntaxKind::MACRO_CALL {
                Some(child)
            } else {
                let inner = if child.kind() == SyntaxKind::EXPR_STMT { child.first_child() } else { Some(child) };
                inner.filter(|n| n.kind() == SyntaxKind::MACRO_EXPR).and_then(|n| n.first_child())
            };
            if let Some(call) = call.and_then(ast::MacroCall::cast).filter(|call| !self.is_in_place(call)) {
                block.names.extend(identifiers(call.syntax()));
            }
        }
        // Two of one name, or an import beside an item, can't be told apart.
        block.imports.retain(|name, _| !block.names.contains(name));
        let block = Rc::new(block);
        self.blocks.borrow_mut().insert(list.clone(), block.clone());
        block
    }

    /// Whether `call` is of a macro of std's that evaluates its arguments in place.
    fn is_in_place(&self, call: &ast::MacroCall) -> bool {
        let Some(path) = call.path().and_then(|path| segments(&path)) else { return false };
        match path.iter().map(String::as_str).filter(|name| !name.is_empty()).collect::<Vec<_>>()[..] {
            [name] => IN_PLACE.contains(&name) && !self.krate.own_macros.contains(name) && !self.imported.borrow().contains(name),
            ["alloc" | "core" | "std", name] => IN_PLACE.contains(&name),
            _ => false,
        }
    }

    /// Whether one of the bodies around may have a variable `name`: `around` has the nodes up to the file.
    fn is_a_variable(&self, around: &[SyntaxNode], name: &str) -> bool {
        // The outermost item that isn't a module, and each argument of a macro on the way.
        let is_top = |n: &&SyntaxNode| {
            n.parent().is_none_or(|p| matches!(p.kind(), SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST)) || is_an_argument(n)
        };
        let tops = around.iter().filter(|n| !matches!(n.kind(), SyntaxKind::MODULE | SyntaxKind::SOURCE_FILE)).filter(is_top);
        tops.into_iter().any(|top| {
            let known = self.variables.borrow().get(top).cloned();
            let of = known.unwrap_or_else(|| {
                let mut names = HashSet::new();
                for node in top.descendants() {
                    if node.kind() == SyntaxKind::IDENT_PAT {
                        names.extend(name_of(&node));
                    } else if let Some(call) = ast::MacroCall::cast(node).filter(|call| !self.is_in_place(call)) {
                        names.extend(identifiers(call.syntax()));
                    }
                }
                let names = Rc::new(names);
                self.variables.borrow_mut().insert(top.clone(), names.clone());
                names
            });
            of.contains(name)
        })
    }

    /// What `Self` is: the type of the `impl` around, or the trait.
    fn self_type(&self, around: &[SyntaxNode], root: usize, depth: usize) -> Option<Definition> {
        let at = around.iter().position(|n| matches!(n.kind(), SyntaxKind::IMPL | SyntaxKind::TRAIT))?;
        let node = &around[at];
        let Some(imp) = ast::Impl::cast(node.clone()) else {
            return in_modules(node).then(|| self.module_of(node, root)).flatten().map(|module| Definition { node: node.clone(), module });
        };
        let ast::Type::PathType(ty) = imp.self_ty()? else { return None };
        self.type_of(&around[at..], root, &segments(&ty.path()?)?, depth + 1)
    }

    /// The type that `path` names, through type aliases, or the variant.
    fn type_of(&self, around: &[SyntaxNode], root: usize, path: &[String], depth: usize) -> Option<Definition> {
        let followed = self.follow(around, root, path, false, depth)?;
        self.through_aliases(followed.last?, depth)
    }

    fn through_aliases(&self, mut found: Definition, depth: usize) -> Option<Definition> {
        for depth in depth..DEEPEST {
            let Some(alias) = ast::TypeAlias::cast(found.node.clone()) else { return Some(found) };
            let ast::Type::PathType(ty) = alias.ty()? else { return None };
            let around: Vec<SyntaxNode> = found.node.ancestors().collect();
            let path = segments(&ty.path()?)?;
            found = self.follow(&around, self.root_of(found.module), &path, false, depth + 1)?.last?;
        }
        None
    }

    /// What `path` names, and when its last name is a member of a type, that.
    fn follow(&self, around: &[SyntaxNode], root: usize, path: &[String], value: bool, depth: usize) -> Option<Followed> {
        if depth > DEEPEST {
            return None;
        }
        let (last, before) = path.split_last()?;
        if path[0] == "Self" {
            let own = self.self_type(around, root, depth)?;
            return match path {
                [_] => Some(Followed { last: Some(own), before: None }),
                [_, name] => Some(Followed { last: self.member(&own, name), before: None }),
                _ => None,
            };
        }
        if let Some(found) = self.scoped(around, root, path, value, false) {
            return Some(Followed { last: Some(found), before: None });
        }
        let of = self.scoped(around, root, before, false, false).filter(|_| !before.is_empty())?;
        if !is_a_type(of.node.kind()) {
            return None;
        }
        let member = self.through_aliases(of.clone(), depth + 1).and_then(|ty| self.member(&ty, last));
        Some(Followed { last: member, before: Some(of) })
    }

    /// The member `name` of `of`: a variant, a trait's item, or what is deprecated in an `impl` of the type.
    fn member(&self, of: &Definition, name: &str) -> Option<Definition> {
        if let Some(found) = Self::inside(of, name) {
            return Some(found);
        }
        let members = self.members.get(name)?.iter().filter(|(_, imp, module)| self.is_for_all(imp, *module, of));
        let (node, _, module) = one(members)?;
        Some(Definition { node: node.clone(), module: *module })
    }

    /// Whether the `impl` `imp` is of the type `of` with any arguments.
    fn is_for_all(&self, imp: &SyntaxNode, module: usize, of: &Definition) -> bool {
        Self::arguments(imp).is_some() && self.type_of_impl(imp, module).as_ref() == Some(of) && self.is_wherever(module, of.module)
    }

    /// Whether every build that has the module `of` has the module `module` too, as far as each `cfg` of that is one of `of`'s.
    fn is_wherever(&self, module: usize, of: usize) -> bool {
        let [cfgs, known] = [module, of].map(|m| &self.krate.modules[m].attrs.cfg);
        cfgs == known || cfgs.iter().all(|cfg| known.iter().any(|of| of == cfg))
    }

    fn type_of_impl(&self, imp: &SyntaxNode, module: usize) -> Option<Definition> {
        let around: Vec<SyntaxNode> = imp.ancestors().collect();
        let ast::Type::PathType(ty) = ast::Impl::cast(imp.clone())?.self_ty()? else { return None };
        // Not by an alias, which may have arguments of its own.
        self.scoped(&around, self.root_of(module), &segments(&ty.path()?)?, false, false)
            .filter(|d| is_a_type(d.node.kind()) && d.node.kind() != SyntaxKind::TYPE_ALIAS)
    }

    /// The arguments of the type that `imp` is of, as they are written, when each is a parameter of `imp`.
    fn arguments(imp: &SyntaxNode) -> Option<Vec<String>> {
        let ast::Type::PathType(ty) = ast::Impl::cast(imp.clone())?.self_ty()? else { return None };
        let list = ty.path()?.segment()?.generic_arg_list();
        let arguments = list.into_iter().flat_map(|l| l.generic_args()).map(|a| a.syntax().text().to_string());
        let mut out: Vec<String> = Vec::new();
        for argument in arguments {
            let is_a_parameter =
                argument.starts_with('\'') && argument != "'_" && argument != "'static" || declares_parameter(imp, &argument);
            if !is_a_parameter || out.contains(&argument) {
                return None;
            }
            out.push(argument);
        }
        Some(out)
    }

    // --- The paths of a file ---

    /// Report the uses in `node`, which is `code`.
    fn walk(&mut self, node: &SyntaxNode, code: &Code<'_>) {
        for node in node.descendants() {
            match node.kind() {
                SyntaxKind::PATH => {
                    if let Some(path) = ast::Path::cast(node) {
                        self.path(&path, code);
                    }
                }
                SyntaxKind::USE_TREE => {
                    if let Some(tree) = ast::UseTree::cast(node) {
                        self.import(&tree, code);
                    }
                }
                SyntaxKind::IDENT_PAT => {
                    if let Some(pattern) = ast::IdentPat::cast(node) {
                        self.name_in_a_pattern(&pattern, code);
                    }
                }
                SyntaxKind::RECORD_EXPR | SyntaxKind::RECORD_PAT | SyntaxKind::TUPLE_STRUCT_PAT => self.fields(&node, code),
                SyntaxKind::ASSOC_TYPE_ARG => {
                    if let Some(argument) = ast::AssocTypeArg::cast(node) {
                        self.associated_type(&argument, code);
                    }
                }
                SyntaxKind::MACRO_CALL => {
                    if let Some(call) = ast::MacroCall::cast(node) {
                        self.arguments_of(&call, code);
                    }
                }
                _ => {}
            }
        }
    }

    fn path(&mut self, path: &ast::Path, code: &Code<'_>) {
        let node = path.syntax();
        let Some(parent) = node.parent() else { return };
        let value = match parent.kind() {
            SyntaxKind::PATH_EXPR | SyntaxKind::PATH_PAT | SyntaxKind::TUPLE_STRUCT_PAT => true,
            // The trait in `<A as Trait>::B` isn't asked for.
            SyntaxKind::PATH_TYPE if !is_the_trait_of_a_path(&parent) => false,
            SyntaxKind::RECORD_EXPR | SyntaxKind::RECORD_PAT => false,
            _ => return,
        };
        let parts: Vec<ast::PathSegment> = path.segments().collect();
        let is_wanted = |s: &ast::PathSegment| s.name_ref().is_some_and(|n| self.wanted.contains(bare(n.text())));
        if !parts.iter().any(is_wanted) || is_assigned_in_a_format(&parent, code) {
            return;
        }
        let around = code.around(node);
        let root = code.root;
        let place = |s: &ast::PathSegment| s.name_ref().map(|n| n.syntax().text_range().start());
        if let Some(ast::PathSegmentKind::Type { type_ref, trait_ref }) = parts[0].kind() {
            // `<A>::b` and `<A as Trait>::b`.
            let [_, member] = parts.as_slice() else { return };
            let Some((at, name)) = place(member).zip(member.name_ref()) else { return };
            let of = match (trait_ref, type_ref) {
                (Some(of), _) | (None, Some(ast::Type::PathType(of))) => of.path(),
                _ => None,
            };
            let of = of.and_then(|p| segments(&p)).and_then(|p| self.type_of(&around, root, &p, 0));
            if let Some(found) = of.and_then(|of| self.member(&of, bare(name.text()))) {
                self.report(node, code, at, &found, value);
            }
            return;
        }
        let Some(names) = segments(path) else { return };
        let mut followed = self.follow(&around, root, &names, value, 0);
        if followed.is_none() && parent.parent().is_some_and(|p| p.kind() == SyntaxKind::TYPE_ARG) {
            // `f::<A>()` with a constant.
            followed = self.follow(&around, root, &names, true, 0).filter(|f| has_kind(f.last.as_ref(), SyntaxKind::CONST));
        }
        let Some(Followed { last, before }) = followed else { return };
        let goes_by_type = before.is_some();
        if let Some(of) = before
            && let Some(at) = parts.iter().rev().nth(1).and_then(place)
        {
            self.report(node, code, at, &of, false);
        }
        let Some((found, mut at)) = last.zip(parts.last().and_then(place)) else { return };
        // `Self::A { .. }` and `Alias::A { .. }` are found with the types, by the whole path.
        // So is `Self::A` where a type is.
        let by_self = names[0] == "Self";
        let whole = match parent.kind() {
            SyntaxKind::RECORD_EXPR | SyntaxKind::RECORD_PAT => goes_by_type || by_self,
            SyntaxKind::PATH_TYPE => by_self,
            _ => false,
        };
        if whole {
            at = node.text_range().start();
        }
        // Only a function's name can be a variable's too.
        if value && names.len() == 1 && found.node.kind() == SyntaxKind::FN && self.is_a_variable(&around, &names[0]) {
            return;
        }
        self.report(node, code, at, &found, value);
    }

    fn import(&mut self, tree: &ast::UseTree, code: &Code<'_>) {
        let Some(Leaf { path, name, last }) = Leaf::of(tree).filter(|leaf| leaf.path.last().is_some_and(|n| self.wanted.contains(n)))
        else {
            return;
        };
        let around = code.around(tree.syntax());
        // The import itself is in the scope, and what it names isn't its own name.
        let around: Vec<SyntaxNode> = around.into_iter().skip_while(|n| n.kind() != SyntaxKind::USE).skip(1).collect();
        let is_self = last.self_token().is_some();
        let by_value = if name.is_some() && !is_self { self.scoped(&around, code.root, &path, true, true) } else { None };
        let value = by_value.is_some();
        let Some(found) = by_value.or_else(|| self.scoped(&around, code.root, &path, false, true)) else { return };
        self.report(tree.syntax(), code, last.syntax().text_range().start(), &found, value);
    }

    fn name_in_a_pattern(&mut self, pattern: &ast::IdentPat, code: &Code<'_>) {
        let node = pattern.syntax();
        let is_plain = pattern.pat().is_none() && pattern.ref_token().is_none() && pattern.mut_token().is_none();
        let Some(name) = pattern.name().map(|n| bare(n.text()).to_string()).filter(|n| is_plain && self.wanted.contains(n)) else { return };
        // `S { a }` always binds.
        if node.parent().is_some_and(|p| p.kind() == SyntaxKind::RECORD_PAT_FIELD && p.first_child().as_ref() == Some(node)) {
            return;
        }
        let around = code.around(node);
        let Some(found) = self.scoped(&around, code.root, &[name], true, false) else { return };
        let is_named = match found.node.kind() {
            SyntaxKind::CONST => true,
            SyntaxKind::STRUCT | SyntaxKind::VARIANT => shape(&found.node) == Shape::Unit,
            _ => false,
        };
        if is_named {
            self.report(node, code, node.text_range().start(), &found, true);
        }
    }

    /// The fields that a value or a pattern of a struct names.
    fn fields(&mut self, node: &SyntaxNode, code: &Code<'_>) {
        let Some(path) = node.children().find_map(ast::Path::cast) else { return };
        let mut named: Vec<(SyntaxNode, TextSize, String)> = Vec::new();
        let mut patterns: Vec<ast::Pat> = Vec::new();
        if let Some(e) = ast::RecordExpr::cast(node.clone()) {
            for field in e.record_expr_field_list().into_iter().flat_map(|l| l.fields()) {
                if let Some(name) = field.field_name() {
                    named.push((field.syntax().clone(), name.syntax().text_range().start(), bare(name.text()).to_string()));
                }
            }
        } else if let Some(p) = ast::RecordPat::cast(node.clone()) {
            for field in p.record_pat_field_list().into_iter().flat_map(|l| l.fields()) {
                let shorthand = || if let Some(ast::Pat::IdentPat(p)) = field.pat() { p.name() } else { None };
                let name = field.name_ref().map(|n| n.text().to_string()).or_else(|| Some(shorthand()?.text().to_string()));
                if let Some(name) = name {
                    named.push((field.syntax().clone(), head_start(field.syntax()), bare(&name).to_string()));
                }
            }
        } else if let Some(p) = ast::TupleStructPat::cast(node.clone()) {
            patterns.extend(p.fields());
        }
        let last = path.segment().and_then(|s| if s.name_ref().is_some() { segments(&path)?.pop() } else { None });
        let by_type = last.is_none_or(|name| name == "Self" || self.wanted.contains(&name));
        if !by_type && !named.iter().any(|(_, _, name)| self.wanted.contains(name)) {
            return;
        }
        let around = code.around(node);
        let Some(names) = segments(&path) else { return };
        let Some(of) = self.type_of(&around, code.root, &names, 0) else { return };
        // rustc doesn't ask for the fields of a variant's value.
        if node.kind() == SyntaxKind::RECORD_EXPR && of.node.kind() == SyntaxKind::VARIANT {
            return;
        }
        let Some((fields, by_name)) = fields_of(&of.node, &self.krate.may_be_set) else { return };
        if !patterns.is_empty() && !by_name {
            // Those after a `..` are counted from the end.
            let rest = patterns.iter().position(|p| matches!(p, ast::Pat::RestPat(_)));
            for (i, pattern) in patterns.iter().enumerate().filter(|(i, _)| Some(*i) != rest) {
                let index = if rest.is_some_and(|rest| i > rest) { (fields.len() + i).checked_sub(patterns.len()) } else { Some(i) };
                if let Some(field) = index.and_then(|index| fields.get(index)) {
                    let found = Definition { node: field.clone(), module: of.module };
                    self.report(pattern.syntax(), code, pattern.syntax().text_range().start(), &found, false);
                }
            }
        }
        for (at_node, at, name) in named {
            let field = if by_name {
                one(fields.iter().filter(|f| name_of(f).as_deref() == Some(&name)))
            } else {
                name.parse::<usize>().ok().and_then(|i| fields.get(i))
            };
            if let Some(field) = field {
                let found = Definition { node: field.clone(), module: of.module };
                self.report(&at_node, code, at, &found, false);
            }
        }
    }

    /// The `B` of `Trait<B = u8>`.
    fn associated_type(&mut self, argument: &ast::AssocTypeArg, code: &Code<'_>) {
        let node = argument.syntax();
        let Some(name) = argument.name_ref().filter(|n| self.wanted.contains(bare(n.text()))) else { return };
        let Some(of) = node.ancestors().find_map(ast::Path::cast).and_then(|p| segments(&p)) else { return };
        let around = code.around(node);
        let of = self.scoped(&around, code.root, &of, false, false).filter(|d| d.node.kind() == SyntaxKind::TRAIT);
        if let Some(found) = of.and_then(|of| Self::inside(&of, bare(name.text()))) {
            self.report(node, code, name.syntax().text_range().start(), &found, false);
        }
    }

    /// The arguments of `call`, when it is of a macro of std's that evaluates them in place.
    fn arguments_of(&mut self, call: &ast::MacroCall, code: &Code<'_>) {
        let Some(group) = call.token_tree().filter(|_| code.depth < DEEPEST && self.is_in_place(call)) else { return };
        let range = group.syntax().text_range();
        let inner = usize::from(range.start()) + 1..usize::from(range.end()).saturating_sub(1);
        if !code.text.get(inner.clone()).is_some_and(|text| self.is_named_in(text)) {
            return;
        }
        let Some(name) = called(call) else { return };
        if name == "matches" {
            // A pattern, perhaps with a guard, is an arm.
            let tokens = group.syntax().children_with_tokens().filter(|c| c.kind() == SyntaxKind::COMMA);
            let mut commas = tokens.map(|c| usize::from(c.text_range().start()));
            let is_one = |end: &usize| body(&code.text[inner.start..*end], self.config.edition).is_some();
            let Some(comma) = commas.find(is_one) else { return };
            self.argument(call, code, inner.start..comma, ("", ""));
            let end = comma + 1 + code.text[comma + 1..inner.end].trim_end().trim_end_matches(',').len();
            self.argument(call, code, comma + 1..end, ("match a { ", " => {} }"));
            return;
        }
        let given = expressions(group.syntax(), code.text, self.config.edition, false).unwrap_or_default();
        if given.is_empty() && name == "vec" {
            // `vec![a; n]` is two statements to a parser.
            self.argument(call, code, inner, ("", ""));
            return;
        }
        if let Some(format) = format_of(&name, self.config.edition).and_then(|i| given.get(i)) {
            self.captured(call, code, format.clone(), &given);
        }
        for at in given {
            self.argument(call, code, at, ("", ""));
        }
    }

    /// The constants that the format string at `format` names: `{A}`. `given` are the arguments of `call`.
    fn captured(&mut self, call: &ast::MacroCall, code: &Code<'_>, format: Range<usize>, given: &[Range<usize>]) {
        let text = &code.text[format.clone()];
        if !text.starts_with(['"', 'r']) || !text.ends_with(['"', '#']) {
            return;
        }
        let is_given = |name: &str| {
            let after = |at: &Range<usize>| code.text[at.clone()].trim_start().strip_prefix(name).map(str::trim_start);
            given.iter().filter_map(after).any(|rest| rest.starts_with('=') && !rest.starts_with("=="))
        };
        let (mut rest, mut seen) = (0, HashSet::new());
        while let Some(open) = text[rest..].find('{').map(|at| rest + at + 1) {
            if text[open..].starts_with('{') {
                rest = open + 1;
                continue;
            }
            rest = open;
            let name = &text[open..open + text[open..].find([':', '}']).unwrap_or_default()];
            let is_plain = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
            // Named again, it is the same argument.
            if !is_plain || !self.wanted.contains(name) || is_given(name) || !seen.insert(name) {
                continue;
            }
            let found = self.scoped(&code.around(call.syntax()), code.root, &[name.to_string()], true, false);
            let is_a_value = |d: &Definition| matches!(d.node.kind(), SyntaxKind::CONST | SyntaxKind::STATIC);
            if let Some(found) = found.filter(is_a_value) {
                let at = TextSize::try_from(format.start + open).unwrap_or_default();
                self.report(call.syntax(), code, at, &found, true);
            }
        }
    }

    /// Report the uses at `at`, a part of the arguments of `call`, parsed between `before` and `after`.
    fn argument(&mut self, call: &ast::MacroCall, code: &Code<'_>, at: Range<usize>, (before, after): (&str, &str)) {
        let text = &code.text[at.clone()];
        let Some(list) = body(&format!("{before}{text}{after}"), self.config.edition) else { return };
        let whole = list.syntax().ancestors().last().map_or_default(|root| root.text().to_string());
        let inner = Code {
            text: &whole,
            add: at.start,
            take: BEFORE.len() + before.len(),
            around: Some((code, call.syntax())),
            root: code.root,
            depth: code.depth + 1,
        };
        self.walk(list.syntax(), &inner);
    }

    // --- A finding ---

    /// Report the use at `at` of `found`, which `node` in `code` names, if it is deprecated.
    fn report(&mut self, node: &SyntaxNode, code: &Code<'_>, at: TextSize, found: &Definition, value: bool) {
        let Said::Deprecated(by, note) = self.deprecation(found.node.ancestors(), self.root_of(found.module)) else { return };
        let around = code.around(node);
        // Only an item is asked what it is in.
        match self.deprecation(around.into_iter().filter(|n| !is_a_part(n.kind())), code.root) {
            Said::Unsure => return,
            Said::Deprecated(here, _) if here == by => return,
            _ => {}
        }
        let Some(path) = self.path_of(found) else { return };
        // What each node between the file and the use says of levels and builds.
        let mut pieces = vec![(code, node)];
        while let Some((outer, call)) = pieces.last().and_then(|(code, _)| code.around) {
            pieces.push((outer, call));
        }
        let mut said = HashMap::new();
        let attrs = pieces.iter().rev().try_fold(crate::outline::Attrs::default(), |all, (_, node)| {
            Some(all.then(&attrs_between(node, &self.krate.may_be_set, &mut said)?))
        });
        let Some(attrs) = attrs else { return };
        crate::work::found(Lint::Deprecated);
        let module = &self.krate.modules[code.root];
        let levels = levels_of(self.krate, self.config, Lint::Deprecated, module, &attrs);
        let Some(file) = self.file(module.file).filter(|_| !levels.is_empty()) else { return };
        let mut place = usize::from(at);
        for (code, _) in &pieces {
            let Some(outer) = (place + code.add).checked_sub(code.take) else { return };
            place = outer;
        }
        let At { line, column } = self::at(&file, TextSize::try_from(place).unwrap_or_default());
        let note = note.map_or_else(String::new, |note| format!(": {note}"));
        let message = format!("use of deprecated {} `{path}`{note}", kind_of(&found.node, value));
        let finding = |level| Finding { lint: Lint::Deprecated, level, line, column, message: message.clone(), suggestion: None };
        self.out.extend(levels.into_iter().map(|level| (file.path.to_path_buf(), finding(level))));
    }

    /// The path of an item, as rustc prints it.
    fn path_of(&self, found: &Definition) -> Option<String> {
        let year = self.config.edition;
        let module = |m: usize| {
            let mut names: Vec<_> = std::iter::successors(Some(m), |&m| self.krate.modules[m].parent)
                .map(|m| self.krate.modules[m].name)
                .filter(|name| !name.is_empty())
                .map(|name| printed(name, year))
                .collect();
            names.reverse();
            names.join("::")
        };
        let join = |before: String, name: &str| if before.is_empty() { name.to_string() } else { format!("{before}::{name}") };
        let own = |node: &SyntaxNode| -> Option<String> {
            if node.kind() != SyntaxKind::TUPLE_FIELD {
                return name_of(node).map(|n| printed(&n, year).into_owned());
            }
            Some(node.parent()?.children().filter(|n| n.kind() == SyntaxKind::TUPLE_FIELD).position(|n| n == *node)?.to_string())
        };
        let mut names = Vec::new();
        for node in found.node.ancestors() {
            match node.kind() {
                SyntaxKind::MODULE if node == found.node => names.extend(own(&node)),
                SyntaxKind::MODULE | SyntaxKind::SOURCE_FILE => break,
                SyntaxKind::IMPL => {
                    let of = self.type_of_impl(&node, found.module)?;
                    let (ty, arguments) = (join(module(of.module), &own(&of.node)?), Self::arguments(&node)?.join(", "));
                    names.reverse();
                    let member = names.join("::");
                    let list = |before: &str| if arguments.is_empty() { String::new() } else { format!("{before}<{arguments}>") };
                    return Some(if of.module == found.module {
                        format!("{ty}{}::{member}", list("::"))
                    } else {
                        format!("{}::{member}", join(module(found.module), &format!("<impl {ty}{}>", list(""))))
                    });
                }
                kind if is_a_definition(kind) => names.push(own(&node)?),
                _ => {}
            }
        }
        names.reverse();
        Some(join(module(found.module), &names.join("::")))
    }
}

impl Code<'_> {
    /// `node` and what it is in, up to the file: out of a macro's argument, the call.
    fn around(&self, node: &SyntaxNode) -> Vec<SyntaxNode> {
        let mut out = Vec::new();
        for ancestor in node.ancestors() {
            let ends = self.around.is_some() && is_an_argument(&ancestor);
            out.push(ancestor);
            if ends {
                break;
            }
        }
        if let Some((outer, call)) = self.around {
            out.extend(outer.around(call));
        }
        out
    }
}

/// Which argument of the macro `name` of std's is a format string that may name constants. Before edition 2021 the string of `panic!` alone isn't one.
fn format_of(name: &str, year: u16) -> Option<usize> {
    match name {
        "eprint" | "eprintln" | "format" | "format_args" | "print" | "println" => Some(0),
        "write" | "writeln" => Some(1),
        "panic" | "unimplemented" | "unreachable" => (year >= 2021).then_some(0),
        "assert" | "debug_assert" => (year >= 2021).then_some(1),
        "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne" => Some(2),
        _ => None,
    }
}

/// Is `node` the statements of an argument that is parsed by itself ([`body`])? Their function is in no file, and starts it.
fn is_an_argument(node: &SyntaxNode) -> bool {
    node.kind() == SyntaxKind::STMT_LIST
        && usize::from(node.text_range().start()) + 1 == BEFORE.len()
        && node.ancestors().last().is_some_and(|root| root.text().to_string().starts_with(BEFORE))
}

/// A name that a `use` brings in, or a glob.
struct Leaf {
    path: Vec<String>,
    /// The name it has here; `None` for a glob.
    name: Option<String>,
    /// The last part of its path, a `self` too.
    last: ast::PathSegment,
}

impl Leaf {
    fn of(tree: &ast::UseTree) -> Option<Leaf> {
        if tree.use_tree_list().is_some() {
            return None;
        }
        let last = tree.path()?.segment()?;
        let mut trees: Vec<ast::UseTree> = tree.syntax().ancestors().filter_map(ast::UseTree::cast).collect();
        trees.reverse();
        let mut path = Vec::new();
        for tree in &trees {
            path.extend(tree.path().map_or_else(|| Some(Vec::new()), |p| segments(&p))?);
        }
        if path.len() > 1 && path.last().is_some_and(|name| name == "self") {
            path.pop();
        }
        let name = match tree.rename() {
            _ if tree.star_token().is_some() => None,
            Some(rename) => Some(rename.name().map_or_else(|| "_".to_string(), |n| bare(n.text()).to_string())),
            None => path.last().cloned(),
        };
        Some(Leaf { path, name, last })
    }
}

/// The only one of `items`.
fn one<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

fn at(file: &File<'_>, offset: TextSize) -> At {
    let (line, column) = file.lines.position(&file.text, offset);
    At { line, column }
}

fn has_kind(found: Option<&Definition>, kind: SyntaxKind) -> bool {
    found.is_some_and(|d| d.node.kind() == kind)
}

/// The names in the tokens of `node`.
fn identifiers(node: &SyntaxNode) -> impl Iterator<Item = String> {
    let tokens = node.descendants_with_tokens().filter_map(NodeOrToken::into_token);
    tokens.filter(|t| t.kind() == SyntaxKind::IDENT).map(|t| bare(t.text()).to_string())
}

fn is_a_type(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::ENUM | SyntaxKind::STRUCT | SyntaxKind::TYPE_ALIAS | SyntaxKind::UNION)
}

fn is_the_trait_of_a_path(ty: &SyntaxNode) -> bool {
    let segment = ty.ancestors().skip(1).take(2).find_map(ast::PathSegment::cast);
    matches!(segment.and_then(|s| s.kind()), Some(ast::PathSegmentKind::Type { trait_ref: Some(of), .. }) if of.syntax() == ty)
}

/// Is `expr` the `a` of `format!("{a}", a = 1)`: the whole left side of an argument that is parsed by itself?
fn is_assigned_in_a_format(expr: &SyntaxNode, code: &Code<'_>) -> bool {
    let Some(assigned) = expr.parent().filter(|_| code.around.is_some()).and_then(ast::BinExpr::cast) else { return false };
    let is_left = assigned.lhs().is_some_and(|lhs| lhs.syntax() == expr);
    is_left
        && matches!(assigned.op_kind(), Some(ast::BinaryOp::Assignment { op: None }))
        && assigned.syntax().parent().is_some_and(|list| is_an_argument(&list))
}

fn variants(node: &SyntaxNode) -> Vec<SyntaxNode> {
    let list = ast::Enum::cast(node.clone()).and_then(|e| e.variant_list());
    list.into_iter().flat_map(|l| l.variants()).map(|v| v.syntax().clone()).collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Unit,
    Tuple,
    Record,
}

fn field_list(node: &SyntaxNode) -> Option<ast::FieldList> {
    node.children().find_map(ast::FieldList::cast)
}

fn shape(node: &SyntaxNode) -> Shape {
    match field_list(node) {
        None => Shape::Unit,
        Some(ast::FieldList::TupleFieldList(_)) => Shape::Tuple,
        Some(ast::FieldList::RecordFieldList(_)) => Shape::Record,
    }
}

/// The fields of a struct, a union or a variant, and whether they have names. `None` when a `cfg` may leave one out.
fn fields_of(node: &SyntaxNode, may: &MaybeSet) -> Option<(Vec<SyntaxNode>, bool)> {
    let (fields, by_name): (Vec<SyntaxNode>, bool) = match field_list(node)? {
        ast::FieldList::RecordFieldList(l) => (l.fields().map(|f| f.syntax().clone()).collect(), true),
        ast::FieldList::TupleFieldList(l) => (l.fields().map(|f| f.syntax().clone()).collect(), false),
    };
    let is_sure = |f: &SyntaxNode| attrs_of(metas(f, may), may).is_some_and(|attrs| attrs.cfg.is_empty());
    (by_name || fields.iter().all(is_sure)).then_some((fields, by_name))
}

/// What rustc calls the item `node`; `value` says it is named as a value.
fn kind_of(node: &SyntaxNode, value: bool) -> &'static str {
    let is_a_member = node.parent().is_some_and(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST);
    match node.kind() {
        SyntaxKind::CONST if is_a_member => "associated constant",
        SyntaxKind::CONST => "constant",
        SyntaxKind::ENUM => "enum",
        SyntaxKind::FN if is_a_member => {
            let takes_self = ast::Fn::cast(node.clone()).and_then(|f| f.param_list()).is_some_and(|l| l.self_param().is_some());
            if takes_self { "method" } else { "associated function" }
        }
        SyntaxKind::FN => "function",
        SyntaxKind::MODULE => "module",
        SyntaxKind::STATIC => "static",
        SyntaxKind::STRUCT if value && shape(node) == Shape::Tuple => "tuple struct",
        SyntaxKind::STRUCT if value && shape(node) == Shape::Unit => "unit struct",
        SyntaxKind::STRUCT => "struct",
        SyntaxKind::TRAIT => "trait",
        SyntaxKind::TYPE_ALIAS if is_a_member => "associated type",
        SyntaxKind::TYPE_ALIAS => "type alias",
        SyntaxKind::UNION => "union",
        SyntaxKind::VARIANT if value && shape(node) == Shape::Tuple => "tuple variant",
        SyntaxKind::VARIANT if value && shape(node) == Shape::Unit => "unit variant",
        SyntaxKind::VARIANT => "variant",
        _ => "field",
    }
}

#[cfg(test)]
mod tests {
    use crate::crate_lints::tests::found;
    use crate::{Config, Lint, lint_source};

    /// The findings of `text`, as `line:column message`, in what rustc says after `use of deprecated `.
    fn said(text: &str) -> Vec<String> {
        let found = lint_source(text, &Config::with_every_preview()).into_iter().filter(|f| f.lint == Lint::Deprecated);
        found.map(|f| format!("{}:{} {}", f.line, f.column, f.message.trim_start_matches("use of deprecated "))).collect()
    }

    /// Each is what rustc 1.100.1 says (2026-12-27).
    #[test]
    fn a_finding_says_what_rustc_says() {
        let cases: &[(&str, &[&str])] = &[
            ("#[deprecated] fn f() {}\nfn g() { f() }", &["2:10 function `f`"]),
            ("#[deprecated = \"a \\\"b\\\"\"] fn f() {}\nfn g() { f() }", &["2:10 function `f`: a \"b\""]),
            ("#[deprecated(since = \"1\", note = \"\")] fn f() {}\nfn g() { f() }", &["2:10 function `f`: "]),
            ("mod r#type { #[deprecated] pub fn r#fn() {} }\nfn g() { r#type::r#fn() }", &["2:18 function `r#type::r#fn`"]),
            ("#[deprecated] struct T(u8);\nfn g(t: T) { let _ = T(1); }", &["2:9 struct `T`", "2:22 tuple struct `T`"]),
            ("enum E { #[deprecated] A { a: u8 } }\nfn g(e: E) { let E::A { a } = e; }", &["2:21 variant `E::A`", "2:25 field `E::A::a`"]),
            (
                "#[deprecated] enum E { A { a: u8 } }\nimpl E { fn g() -> E { Self::A { a: 1 } } }",
                &["2:6 enum `E`", "2:20 enum `E`", "2:24 variant `E::A`"],
            ),
            ("struct T(#[deprecated] u8, u8);\nfn g(T(a, .., _): T) {}", &["2:8 field `T::0`"]),
            (
                "struct S<T>(T);\nimpl<T> S<T> { #[deprecated] fn n() {} }\nfn g() { S::<u8>::n() }",
                &["3:19 associated function `S::<T>::n`"],
            ),
            (
                "mod a { pub struct S; }\nmod b { impl super::a::S { #[deprecated] pub fn n(&self) {} } }\nfn g() { a::S::n(&a::S) }",
                &["3:16 method `b::<impl a::S>::n`"],
            ),
            ("trait T { #[deprecated] type A; }\nfn g(_: impl T<A = u8>) {}", &["2:16 associated type `T::A`"]),
            ("trait T { #[deprecated] type A; fn g() -> Self::A; }", &["1:43 associated type `T::A`"]),
            ("#[deprecated] const A: u8 = 1;\nfn g() { println!(\"é {A} {A}\") }", &["2:23 constant `A`"]),
        ];
        for (text, expected) in cases {
            assert_eq!(said(text), *expected, "{text}");
        }
    }

    #[test]
    fn a_use_in_another_file_is_found() {
        let files = [
            ("src/lib.rs", "pub mod a;\nmod b;\nmod c;\n#[deprecated]\npub mod old;\nfn g() { old::f(); }\n"),
            ("src/a.rs", "#[deprecated]\npub fn f() {}\npub fn g() { f() }\n"),
            ("src/b.rs", "use crate::a::f as renamed;\nfn g() {\n    renamed();\n}\n"),
            ("src/c.rs", "mod inner {\n    use super::super::a;\n    fn g() { a::f(); a::g(); }\n}\n"),
            // In the deprecated module, which another file says it is.
            ("src/old.rs", "pub fn f() { h() }\nfn h() { inner::f() }\nmod inner;\n"),
            ("src/old/inner.rs", "pub fn f() { super::f() }\n"),
            ("tests/it.rs", "#[test]\nfn t() { a::a::f() }\n"),
        ];
        assert_eq!(found(&files, Lint::Deprecated), ["src/a.rs:3", "src/b.rs:1", "src/b.rs:3", "src/c.rs:3", "src/lib.rs:6"]);
    }

    #[test]
    fn what_another_build_may_have_is_no_finding() {
        let lib = |f: &str| format!("mod a {{ {f} }}\nfn g() {{ a::f() }}\n");
        let lines = |f: &str| found(&[("src/lib.rs", &lib(f))], Lint::Deprecated);
        assert_eq!(lines("#[cfg(unix)] #[deprecated] pub fn f() {}"), ["src/lib.rs:2"]);
        for f in [
            "#[cfg(unix)] #[deprecated] pub fn f() {} #[cfg(windows)] pub fn f() {}",
            "#[cfg(unix)] #[deprecated] pub fn f() {} #[cfg(windows)] pub use b::f;",
            "#[cfg_attr(unix, deprecated)] pub fn f() {}",
        ] {
            assert_eq!(lines(f), [""; 0], "{f}");
        }
    }

    #[test]
    fn an_impl_in_a_module_of_another_build_is_no_finding() {
        let of = |lib: &str| {
            let files = [
                ("src/lib.rs", lib),
                ("src/sys/windows.rs", "impl crate::Handle { #[deprecated] pub fn open() {} }\n"),
                ("src/sys/unix.rs", "impl crate::Handle { pub fn open() {} }\n"),
            ];
            found(&files, Lint::Deprecated)
        };
        let by_path = "pub struct Handle;\n#[cfg(windows)]\n#[path = \"sys/windows.rs\"]\nmod sys;\n#[cfg(unix)]\n#[path = \"sys/unix.rs\"]\nmod sys;\nfn g() { Handle::open() }\n";
        let inline = "pub struct Handle;\n#[cfg(feature = \"a\")]\nmod a { impl super::Handle { #[deprecated] pub fn open() {} } }\n#[cfg(not(feature = \"a\"))]\nimpl Handle { pub fn open() {} }\nfn g() { Handle::open() }\n";
        for lib in [by_path, inline] {
            assert_eq!(of(lib), [""; 0], "{lib}");
        }
        // Where the type is there, so is the `impl`.
        let same = "#[cfg(unix)]\nmod a {\n    pub struct Handle;\n    impl Handle { #[deprecated] pub fn open() {} }\n    fn g() { Handle::open() }\n}\n";
        assert_eq!(of(same), ["src/lib.rs:5"]);
    }

    #[test]
    fn a_macro_of_the_crate_s_own_isn_t_std_s() {
        let old = "#[deprecated] pub const A: usize = 1;\n";
        for own in [
            "macro_rules! println { ($($t:tt)*) => {}; }\npub fn g() { println!(\"{}\", A); println!(\"{A}\"); }\n",
            "pub fn g() { macro_rules! println { ($($t:tt)*) => {}; } println!(\"{}\", A); }\n",
            "mod k { macro_rules! matches { ($($t:tt)*) => {}; } pub(crate) use matches; }\npub fn g() { k::matches!(A, 1); }\n",
            "use other::println;\npub fn g() { println!(\"{A}\"); }\n",
            "pub fn g() { other::println!(\"{A}\"); }\n",
        ] {
            assert_eq!(said(&format!("{old}{own}")), [""; 0], "{own}");
        }
        assert_eq!(said(&format!("{old}pub fn g() {{ std::println!(\"{{A}}\"); }}\n")), ["2:30 constant `A`"]);
        // One that the library hands to the package's other crates.
        let files = [
            ("src/lib.rs", "#[macro_export]\nmacro_rules! println { ($($t:tt)*) => {}; }\n"),
            ("tests/it.rs", "#[macro_use]\nextern crate a;\n#[deprecated]\nconst A: u8 = 1;\nfn g() { println!(\"{A}\"); }\n"),
        ];
        assert_eq!(found(&files, Lint::Deprecated), [""; 0]);
    }

    #[test]
    fn only_an_attribute_counts() {
        let has = |text: &str| crate::outline::outline(text, 2024).deprecates;
        for text in ["# [ deprecated ( note = \"\") ] fn f() {}", "#![deprecated]", "fn f() { struct S { #[deprecated = \"\"] a: u8 } }"] {
            assert!(has(text), "{text}");
        }
        for text in
            ["#[allow(deprecated)] fn f() {}", "const A: &str = \"#[deprecated]\";", "// #[deprecated]", "#[doc(a, deprecated)] fn f() {}"]
        {
            assert!(!has(text), "{text}");
        }
    }

    /// The work grows with the uses, and with the deprecated items.
    #[test]
    fn the_steps_grow_with_the_size() {
        let text = |n: usize| -> String {
            (0..n)
                .map(|i| format!("mod m{i} {{ #[deprecated] pub fn f{i}() {{}} }}\nfn g{i}() {{ m{i}::f{i}(); let a = m{i}::f{i}; }}\n"))
                .collect()
        };
        let [small, large] = [100, 400].map(|n| {
            let text = text(n);
            crate::work::steps(|| drop(lint_source(&text, &Config::with_every_preview())))
        });
        assert!(large < small * 6, "{small} steps, then {large}");
        // Without a clock in the count, a time that is out of all proportion still shows.
        assert_eq!(said(&text(400)).len(), 800);
    }
}
