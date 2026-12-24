//! `clippy::large_enum_variant` on the index (nagz#32, nagz#9): the sizes of an enum's variants from the types of their
//! fields, with what rustc says of std's types (`layouts.rs`). No body is inferred.
//!
//! As clippy 1.100.1's `large_enum_variant.rs` and `approx_ty_size`: a variant is as large as its fields together, with no
//! padding between them; a type parameter counts for nothing, and so does what is in it: a type that has no layout before
//! its parameters are known is the sum of its fields. The lint fires when the largest variant is more than 200 bytes larger
//! than the next.
//!
//! Sizes are ranges (`Layout`). The lint speaks when every size in them gives the same answer. Otherwise, and when the size
//! of a field isn't known, the enum is in `Checked::unknown`, and nothing is reported.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use hir::Semantics;
use ide_db::RootDatabase;
use ide_db::base_db::{CrateOrigin, LangCrateOrigin};
use ra_ap_hir as hir;
use ra_ap_hir_def::layout::IntegerType;
use ra_ap_ide_db as ide_db;
use ra_ap_syntax::{AstNode, SyntaxNode, ast};
use ra_ap_vfs::FileId;

use crate::layouts::{Ask, Fact, Facts, Layout, PLACEHOLDER, Repr};

/// clippy's default for `enum-variant-size-threshold`.
const THRESHOLD: u64 = 200;

/// How deep a type is followed: one that holds itself, which rustc rejects, has no end.
const DEPTH: usize = 64;

/// Why a type has no layout.
#[derive(Clone, Debug, PartialEq, Eq)]
enum No {
    /// It depends on a type parameter: clippy goes by its fields.
    Generic,
    /// rustc is yet to be asked.
    Asked,
    Unknown(String),
}

type Known = Result<Layout, No>;

pub struct Checked {
    /// The enums whose variants differ too much.
    pub large: Vec<SyntaxNode>,
    /// The enums that no answer is given for, and why.
    pub unknown: Vec<(SyntaxNode, String)>,
    pub enums: usize,
}

/// Checks every enum in `files`, asking rustc about the std types in them that `facts` doesn't have.
///
/// # Errors
/// rustc can't be asked, or std's source isn't there.
pub fn check(sema: &Semantics<'_, RootDatabase>, files: &[FileId], facts: &mut Facts) -> Result<Checked, String> {
    let enums = enums(sema, files);
    let std = Std::of(sema.db);
    if std.paths.is_empty() {
        return Err("large_enum_variant needs the standard library's source: rustup component add rust-src".to_owned());
    }
    loop {
        let types = Types { db: sema.db, std: &std, facts, asks: RefCell::default(), seen: RefCell::default() };
        let verdicts: Vec<Result<bool, No>> = enums.iter().map(|(e, _)| types.is_large(*e)).collect();
        let asks = types.asks.into_inner();
        if !asks.is_empty() {
            // Every type asked about has an answer afterwards, so this ends.
            facts.learn(&asks)?;
            continue;
        }
        let mut checked = Checked { large: Vec::new(), unknown: Vec::new(), enums: enums.len() };
        for ((_, node), verdict) in enums.into_iter().zip(verdicts) {
            match verdict {
                Ok(true) => checked.large.push(node),
                Ok(false) => {}
                Err(No::Unknown(why)) => checked.unknown.push((node, why)),
                Err(No::Generic | No::Asked) => checked.unknown.push((node, "a field has no layout".to_owned())),
            }
        }
        return Ok(checked);
    }
}

/// The enums written in `files`, in bodies too, and those that a macro call in them makes.
fn enums(sema: &Semantics<'_, RootDatabase>, files: &[FileId]) -> Vec<(hir::Enum, SyntaxNode)> {
    let db = sema.db;
    let mut found = Vec::new();
    let mut crates = Vec::new();
    for &file in files {
        let Some(module) = sema.file_to_module_def(file) else { continue };
        if !crates.contains(&module.krate(db)) {
            crates.push(module.krate(db));
        }
        let tree = sema.parse_guess_edition(file);
        let nodes = tree.syntax().descendants().filter_map(ast::Enum::cast);
        found.extend(nodes.filter_map(|node| Some((sema.to_def(&node)?, node.syntax().clone()))));
    }
    for module in crates.iter().flat_map(|krate| krate.modules(db)) {
        for def in module.declarations(db) {
            let hir::ModuleDef::Adt(hir::Adt::Enum(e)) = def else { continue };
            let Some(source) = sema.source(e) else { continue };
            if source.file_id.is_macro() {
                found.push((e, source.value.syntax().clone()));
            }
        }
    }
    let mut seen = HashSet::new();
    found.retain(|(e, _)| seen.insert(*e));
    found
}

/// Where another crate finds std's types.
struct Std<'db> {
    paths: HashMap<hir::Adt, String>,
    /// The names it has for a type with its arguments: `AtomicBool` is stable, the `Atomic<bool>` that it stands for isn't.
    aliases: HashMap<hir::Type<'db>, String>,
    sized: Option<hir::Trait>,
}

impl<'db> Std<'db> {
    fn of(db: &'db RootDatabase) -> Std<'db> {
        let mut std = Std { paths: HashMap::new(), aliases: HashMap::new(), sized: None };
        let crates = hir::Crate::all(db);
        // What is public is what a crate that isn't std's sees.
        let outside = crates.iter().find(|k| !matches!(k.origin(db), CrateOrigin::Lang(_))).map(|k| k.root_module(db));
        for (name, lang) in [("std", LangCrateOrigin::Std), ("alloc", LangCrateOrigin::Alloc), ("core", LangCrateOrigin::Core)] {
            let Some(krate) = crates.iter().find(|k| k.origin(db) == CrateOrigin::Lang(lang)) else { continue };
            let mut seen = HashSet::new();
            let mut next = VecDeque::from([(krate.root_module(db), name.to_owned())]);
            while let Some((module, path)) = next.pop_front() {
                if !seen.insert(module) {
                    continue;
                }
                let mut items: Vec<(String, hir::ModuleDef)> = module
                    .scope(db, outside)
                    .into_iter()
                    .filter_map(|(name, def)| match def {
                        hir::ScopeDef::ModuleDef(def) => Some((format!("{path}::{}", name.as_str()), def)),
                        _ => None,
                    })
                    .collect();
                items.sort_by(|(a, _), (b, _)| a.cmp(b));
                for (path, def) in items {
                    match def {
                        hir::ModuleDef::Module(m) => next.push_back((m, path)),
                        hir::ModuleDef::Adt(adt) => {
                            std.paths.entry(adt).or_insert(path);
                        }
                        hir::ModuleDef::TypeAlias(alias) => {
                            let of = alias.ty(db);
                            if of.as_adt().is_some() && of.generic_params(db).is_empty() {
                                std.aliases.entry(of).or_insert(path);
                            }
                        }
                        hir::ModuleDef::Trait(t) if path == "std::marker::Sized" => std.sized = Some(t),
                        _ => {}
                    }
                }
            }
        }
        std
    }
}

struct Types<'a, 'db> {
    db: &'db RootDatabase,
    std: &'a Std<'db>,
    facts: &'a Facts,
    /// What rustc is to be asked.
    asks: RefCell<BTreeSet<Ask>>,
    seen: RefCell<HashMap<hir::Type<'db>, Known>>,
}

fn unknown<T>(why: impl Into<String>) -> Result<T, No> {
    Err(No::Unknown(why.into()))
}

/// Every answer, or the first that isn't one. All of them are looked at, so that rustc is asked about them together.
fn all<T>(each: impl Iterator<Item = Result<T, No>>) -> Result<Vec<T>, No> {
    each.collect::<Vec<_>>().into_iter().collect()
}

impl<'db> Types<'_, 'db> {
    fn is_large(&self, e: hir::Enum) -> Result<bool, No> {
        let variants = e.variants(self.db);
        if variants.len() < 2 {
            return Ok(false);
        }
        let size = |v: &hir::EnumVariant| self.sum(v.fields(self.db).iter().map(|f| f.ty(self.db)), 0);
        let sizes = all(variants.iter().map(size))?;
        let two = |of: fn(&(u64, u64)) -> u64| {
            let mut sizes: Vec<u64> = sizes.iter().map(of).collect();
            sizes.sort_unstable_by(|a, b| b.cmp(a));
            (sizes[0], sizes[1])
        };
        let (least, greatest) = (two(|s| s.0), two(|s| s.1));
        if least.0.saturating_sub(greatest.1) > THRESHOLD {
            return Ok(true);
        }
        if greatest.0.saturating_sub(least.1) <= THRESHOLD {
            return Ok(false);
        }
        unknown(format!("an enum in it may be larger or smaller by its tag, and that decides ({} to {} bytes)", least.0, greatest.0))
    }

    fn sum(&self, types: impl Iterator<Item = hir::Type<'db>>, depth: usize) -> Result<(u64, u64), No> {
        let sizes = all(types.map(|ty| self.clippys(&ty, depth + 1)))?;
        Ok(sizes.iter().fold((0, 0), |(a, b), s| (a.saturating_add(s.0), b.saturating_add(s.1))))
    }

    /// clippy's `approx_ty_size`.
    fn clippys(&self, ty: &hir::Type<'db>, depth: usize) -> Result<(u64, u64), No> {
        match self.layout(ty, depth) {
            Err(No::Generic) => {}
            known => return known.map(|l| l.size),
        }
        if ty.is_tuple() {
            return self.sum(ty.tuple_fields(self.db).into_iter(), depth);
        }
        if let Some((of, len)) = ty.as_array(self.db) {
            let (a, b) = self.clippys(&of, depth + 1)?;
            return Ok((a.saturating_mul(len as u64), b.saturating_mul(len as u64)));
        }
        match ty.as_adt() {
            None => Ok((0, 0)),
            Some(hir::Adt::Struct(_)) => self.sum(ty.fields(self.db).into_iter().map(|(_, ty)| ty), depth),
            Some(adt) => {
                let sums = match adt {
                    hir::Adt::Enum(e) => all(self.variants(ty, e)?.into_iter().map(|v| self.sum(v.into_iter(), depth)))?,
                    _ => all(ty.fields(self.db).iter().map(|(_, ty)| self.clippys(ty, depth + 1)))?,
                };
                Ok(sums.iter().fold((0, 0), |(a, b), s| (a.max(s.0), b.max(s.1))))
            }
        }
    }

    fn layout(&self, ty: &hir::Type<'db>, depth: usize) -> Known {
        if depth > DEPTH {
            return unknown("a type nests too deep");
        }
        if let Some(known) = self.seen.borrow().get(ty) {
            return known.clone();
        }
        let known = self.layout_of(ty, depth + 1);
        self.seen.borrow_mut().insert(ty.clone(), known.clone());
        known
    }

    fn layout_of(&self, ty: &hir::Type<'db>, depth: usize) -> Known {
        let db = self.db;
        let each = |types: Vec<hir::Type<'db>>| all(types.iter().map(|ty| self.layout(ty, depth)));
        if ty.as_type_param(db).is_some() {
            return Err(No::Generic);
        }
        if ty.is_never() || ty.is_unit() {
            return Ok(Layout::exact(0, 1));
        }
        if ty.is_tuple() {
            return Ok(Layout::of_struct(&each(ty.tuple_fields(db))?, Repr::default()));
        }
        if ty.is_array() {
            let Some((of, len)) = ty.as_array(db) else {
                // `[T; N]`: clippy counts nothing for it.
                return if ty.generic_params(db).is_empty() { unknown("an array's length isn't known") } else { Err(No::Generic) };
            };
            return Ok(self.layout(&of, depth)?.array(len as u64));
        }
        let Some(adt) = ty.as_adt() else {
            return match self.fact(ty)? {
                Fact::Is { size, align } => Ok(Layout::exact(size, align)),
                _ => unknown(format!("rustc has no one size for `{}`", self.name(ty)?)),
            };
        };
        if self.is_std(adt) {
            let fact = self.fact(ty);
            match fact {
                Ok(Fact::Is { size, align }) => return Ok(Layout::exact(size, align)),
                Ok(Fact::Unknown) => return unknown(format!("rustc knows no `{}` outside of std", self.name(ty)?)),
                // `Option<{P}>` and the like: from its fields. While rustc is asked, those are worth asking about too.
                Ok(Fact::Varies) => {}
                Err(No::Asked) if matches!(adt, hir::Adt::Enum(_)) => {}
                Err(no) => return Err(no),
            }
            let known = self.by_fields(ty, adt, depth);
            return if fact.is_err() { Err(No::Asked) } else { known };
        }
        self.by_fields(ty, adt, depth)
    }

    fn by_fields(&self, ty: &hir::Type<'db>, adt: hir::Adt, depth: usize) -> Known {
        let db = self.db;
        let options = match adt {
            hir::Adt::Struct(s) => s.repr(db),
            hir::Adt::Enum(e) => e.repr(db),
            hir::Adt::Union(u) => {
                use ra_ap_hir_def::{AdtId, attrs::AttrFlags};
                AttrFlags::repr(db, AdtId::from(hir::Adt::from(u)))
            }
        };
        let repr = options.map_or_else(Repr::default, |o| Repr {
            in_order: o.c(),
            c: o.c(),
            int: o.int.and_then(|int| match int {
                IntegerType::Fixed(int, _) => Some(int.size().bytes()),
                IntegerType::Pointer(_) => None,
            }),
            align: o.align.map(|a| a.bytes()),
            pack: o.pack.map(|a| a.bytes()),
        });
        if options.is_some_and(|o| o.simd() || o.scalable() || matches!(o.int, Some(IntegerType::Pointer(_)))) {
            return unknown(format!("`{}` has a `repr` that isn't followed", adt.name(db).as_str()));
        }
        let fields = |types: Vec<hir::Type<'db>>| all(types.iter().map(|ty| self.layout(ty, depth)));
        if let hir::Adt::Enum(e) = adt {
            let variants = all(self.variants(ty, e)?.into_iter().map(fields))?;
            let numbered = e.variants(db).iter().any(|v| v.value(db).is_some());
            return Ok(Layout::of_enum(&variants, repr, numbered));
        }
        let fields = fields(ty.fields(db).into_iter().map(|(_, ty)| ty).collect())?;
        Ok(if matches!(adt, hir::Adt::Union(_)) { Layout::of_union(&fields, repr) } else { Layout::of_struct(&fields, repr) })
    }

    /// The types of the fields of each variant of `ty`.
    fn variants(&self, ty: &hir::Type<'db>, e: hir::Enum) -> Result<Vec<Vec<hir::Type<'db>>>, No> {
        let args = self.args(ty, e.into())?;
        let field = |f: &hir::Field| {
            let of = f.ty(self.db);
            if args.is_empty() { of } else { of.instantiate(self.db, &args) }
        };
        Ok(e.variants(self.db).iter().map(|v| v.fields(self.db).iter().map(field).collect()).collect())
    }

    /// The type arguments of `ty`; it has no other kind, but for lifetimes.
    fn args(&self, ty: &hir::Type<'db>, adt: hir::Adt) -> Result<Vec<hir::Type<'db>>, No> {
        let params = hir::GenericDef::from(adt).type_or_const_params(self.db);
        if params.iter().any(|p| p.as_type_param(self.db).is_none()) {
            return unknown(format!("`{}` has a const argument", adt.name(self.db).as_str()));
        }
        Ok(ty.as_adt_with_args().map_or_else(Vec::new, |(_, args)| args.into_iter().flatten().collect()))
    }

    fn is_std(&self, adt: hir::Adt) -> bool {
        matches!(adt.module(self.db).krate(self.db).origin(self.db), CrateOrigin::Lang(_))
    }

    /// What rustc says of `ty`, a type of std's or the language's.
    fn fact(&self, ty: &hir::Type<'db>) -> Result<Fact, No> {
        let name = self.name(ty)?;
        if let Some(fact) = self.facts.get(&name) {
            return Ok(fact);
        }
        // Fewest type arguments first: std's defaults are often unstable, and nobody else can write them.
        let mut spellings: Vec<String> = Vec::new();
        for more in 0.. {
            let spelling = self.spell(ty, more)?;
            let last = spelling == name;
            if spellings.last() != Some(&spelling) {
                spellings.push(spelling);
            }
            if last {
                break;
            }
        }
        self.asks.borrow_mut().insert(Ask { name, spellings });
        Err(No::Asked)
    }

    fn name(&self, ty: &hir::Type<'db>) -> Result<String, No> {
        self.spell(ty, usize::MAX)
    }

    /// `ty` as the probe can write it, with [`PLACEHOLDER`] for what it can't name, and `more` of the type arguments that are
    /// their parameters' defaults.
    fn spell(&self, ty: &hir::Type<'db>, more: usize) -> Result<String, No> {
        let db = self.db;
        if let Some((of, _)) = ty.as_reference() {
            return Ok(format!("&{}", self.spell(&of, more)?));
        }
        if let Some((of, _)) = ty.as_raw_ptr() {
            return Ok(format!("*const {}", self.spell(&of, more)?));
        }
        if let Some(of) = ty.as_slice() {
            return Ok(format!("[{}]", self.spell(&of, more)?));
        }
        if let Some(builtin) = ty.as_builtin() {
            return Ok(builtin.name().as_str().to_owned());
        }
        if ty.is_never() {
            return Ok("!".to_owned());
        }
        if ty.is_tuple() {
            let each = all(ty.tuple_fields(db).iter().map(|ty| self.spell(ty, more)))?;
            return Ok(format!("({})", each.iter().map(|ty| format!("{ty},")).collect::<String>()));
        }
        if ty.is_array() {
            let Some((of, len)) = ty.as_array(db) else { return unknown("an array's length isn't known") };
            return Ok(format!("[{}; {len}]", self.spell(&of, more)?));
        }
        // Behind a pointer: which trait or which function it is makes no difference.
        if ty.as_dyn_trait().is_some() {
            return Ok("dyn D".to_owned());
        }
        if ty.is_fn() {
            return Ok("fn()".to_owned());
        }
        let adt = match ty.as_adt() {
            Some(adt) if self.is_std(adt) => adt,
            None if ty.as_type_param(db).is_none() => return unknown("a field's type isn't one that can be named"),
            // All that stands for it is sized.
            _ if self.std.sized.is_some_and(|sized| ty.impls_trait(db, sized, &[])) => return Ok(PLACEHOLDER.to_owned()),
            _ => return unknown("a pointer to a type without a size of its own"),
        };
        if let Some(alias) = self.std.aliases.get(ty) {
            return Ok(alias.clone());
        }
        let Some(path) = self.std.paths.get(&adt) else {
            return unknown(format!("`{}` is private in std", adt.name(db).as_str()));
        };
        let args = self.args(ty, adt)?;
        let params = hir::GenericDef::from(adt).type_or_const_params(db);
        let is_default = |(param, arg): &(hir::TypeOrConstParam, &hir::Type<'db>)| {
            let default = param.as_type_param(db).and_then(|p| p.default(db));
            default.is_some_and(|d| d.generic_params(db).is_empty() && matches!((self.name(&d), self.name(arg)), (Ok(a), Ok(b)) if a == b))
        };
        let defaults = params.into_iter().zip(&args).rev().take_while(is_default).count();
        let shown = (args.len() - defaults).saturating_add(more).min(args.len());
        let args = all(args[..shown].iter().map(|ty| self.spell(ty, more)))?;
        Ok(if args.is_empty() { path.clone() } else { format!("{path}<{}>", args.join(", ")) })
    }
}
