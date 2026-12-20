//! Every module of the chosen crates: rust-analyzer's diagnostics, and the expressions it could not type.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use ra_ap_hir::{self as hir, AssocItem, Crate, DefWithBody, HirFileId, Module, ModuleDef, Semantics};
use ra_ap_hir_def::{DefWithBodyId, expr_store::Body, hir::Expr};
use ra_ap_hir_ty::InferenceResult;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::SourceDatabase as _;
use ra_ap_paths::{AbsPathBuf, Utf8PathBuf};
use ra_ap_syntax::{AstNode, SyntaxNode, TextRange, ast};
use ra_ap_vfs::{FileId, Vfs};

use crate::codes::{Outcome, describe};
use crate::load::{CrateInfo, Loaded};
use crate::report::{Counts, Finding, NotChecked, Place, Report};
use crate::{more, paths};

pub struct Checker<'a> {
    pub vfs: &'a Vfs,
    pub root: &'a Path,
    pub crates: &'a HashMap<PathBuf, CrateInfo>,
}

impl Checker<'_> {
    pub fn place(&self, db: &RootDatabase, file: FileId, range: TextRange) -> Place {
        let path = self.vfs.file_path(file);
        let path = path.as_path().map(|p| PathBuf::from(p.as_str())).unwrap_or_default();
        let file_name = path.strip_prefix(self.root).unwrap_or(&path).display().to_string();
        let text = db.file_text(file).text(db);
        let (line, column) = line_column(text, usize::from(range.start()));
        let last = usize::from(range.end()).max(usize::from(range.start()) + 1) - 1;
        Place { file: file_name, line, column, end_line: line_column(text, last).0 }
    }

    /// The workspace's crates: each target cargo would build, by package name and main file.
    pub fn crates(&self, db: &RootDatabase, report: &mut Report) -> Vec<(Crate, CrateInfo)> {
        let mut found = Vec::new();
        for krate in Crate::all(db) {
            let root = self.vfs.file_path(krate.root_file(db));
            let Some(root) = root.as_path() else { continue };
            let Some(info) = self.crates.get(Path::new(root.as_str())) else { continue };
            if info.missing_features.is_empty() {
                found.push((krate, info.clone()));
            } else {
                // Cargo skips it too, so it is no hole in the answer for these features; it is one for another set.
                let place = self.place(db, krate.root_file(db), TextRange::empty(0.into()));
                let reason = format!("required features are off: {}", info.missing_features.join(", "));
                report.not_checked.push(NotChecked {
                    kind: "required-features",
                    place: Some(place),
                    krate: Some(info.package.clone()),
                    reason,
                });
            }
        }
        found
    }

    /// Checks `crates` on `threads` threads, each with its own handle on the database.
    pub fn check(&self, db: &RootDatabase, crates: &[(Crate, CrateInfo)], threads: usize) -> Report {
        let modules: Vec<(Module, &str)> =
            hir::attach_db(db, || crates.iter().flat_map(|(c, i)| c.modules(db).into_iter().map(|m| (m, i.package.as_str()))).collect());
        let next = AtomicUsize::new(0);
        let whole = Mutex::new(Report::default());
        std::thread::scope(|scope| {
            for _ in 0..threads.max(1) {
                let db = db.clone();
                let (next, whole, modules) = (&next, &whole, &modules);
                std::thread::Builder::new()
                    .stack_size(64 << 20) // inference recurses, and rust-analyzer gives its threads more than 2 MiB
                    .spawn_scoped(scope, move || {
                        let mut report = Report::default();
                        hir::attach_db(&db, || {
                            let sema = Semantics::new(&db);
                            while let Some(&(module, package)) = modules.get(next.fetch_add(1, Ordering::Relaxed)) {
                                self.module(&sema, module, package, &mut report);
                            }
                        });
                        let mut whole = whole.lock().expect("a checking thread panicked");
                        whole.findings.append(&mut report.findings);
                        whole.not_checked.append(&mut report.not_checked);
                        add(&mut whole.counts, &report.counts);
                    })
                    .expect("a thread");
            }
        });
        let mut report = whole.into_inner().expect("a checking thread panicked");
        report.counts.crates = crates.len();
        report.counts.modules = modules.len();
        report
    }

    fn module(&self, sema: &Semantics<'_, RootDatabase>, module: Module, package: &str, report: &mut Report) {
        let db = sema.db;
        let source = module.definition_source_file_id(db);
        let is_inline = !module.is_crate_root(db) && module.parent(db).is_some_and(|p| p.definition_source_file_id(db) == source);
        let file = match source {
            HirFileId::FileId(file) if !is_inline => Some(file),
            _ => None,
        };
        let mut inactive = Vec::new();
        let before = report.findings.len();
        // `Module::diagnostics` goes down into inline modules itself.
        if !is_inline {
            let mut diagnostics = Vec::new();
            module.diagnostics(db, &mut diagnostics, false);
            for diagnostic in &diagnostics {
                match describe(sema, module.krate(db), diagnostic) {
                    Outcome::Error { code, at, message } => report.findings.push(Finding {
                        place: self.place(db, at.file_id, at.range),
                        code: code.to_owned(),
                        source: "ra",
                        message,
                        krate: package.to_owned(),
                    }),
                    Outcome::NotChecked { kind, at, reason } => report.not_checked.push(NotChecked {
                        kind,
                        place: Some(self.place(db, at.file_id, at.range)),
                        krate: Some(package.to_owned()),
                        reason,
                    }),
                    Outcome::Inactive(at) => {
                        report.counts.inactive += 1;
                        inactive.push(at);
                    }
                    Outcome::Lint => {}
                }
            }
        }
        if let Some(file) = file {
            let id = file.file_id(db);
            for error in file.parse_errors(db).into_iter().flatten() {
                report.findings.push(Finding {
                    place: self.place(db, id, error.range()),
                    code: "syntax".to_owned(),
                    source: "ra",
                    message: error.to_string(),
                    krate: package.to_owned(),
                });
            }
            let skip: Vec<TextRange> = inactive.iter().filter(|r| r.file_id == id).map(|r| r.range).collect();
            let mut own = paths::unresolved(sema, file, &skip);
            let tree = sema.parse(file);
            own.extend(more::duplicates(tree.syntax(), &skip));
            if let Some(dir) = self.child_dir(module.is_crate_root(db), id) {
                own.extend(more::two_files(tree.syntax(), &dir, &|p| self.has_file(p), &skip));
            }
            for name in own {
                report.findings.push(Finding {
                    place: self.place(db, id, name.range),
                    code: name.code.to_owned(),
                    source: "own",
                    message: name.message,
                    krate: package.to_owned(),
                });
            }
        }
        if let Some(file) = file {
            follow_ups(sema.parse(file).syntax(), &self.place(db, file.file_id(db), TextRange::empty(0.into())).file, before, report);
        }
        let mut bodies = BTreeSet::new();
        for body in module_bodies(db, module) {
            self.body(sema, body, package, report, &mut bodies);
        }
    }

    /// Where a file's `mod x;` looks: its own directory for a crate's main file and a `mod.rs`.
    fn child_dir(&self, is_root: bool, file: FileId) -> Option<PathBuf> {
        let path = self.vfs.file_path(file);
        let path = PathBuf::from(path.as_path()?.as_str());
        let beside = is_root || path.file_name().is_some_and(|n| n == "mod.rs");
        Some(if beside { path.parent()?.to_path_buf() } else { path.with_extension("") })
    }

    fn has_file(&self, path: &Path) -> bool {
        let path = Utf8PathBuf::from_path_buf(path.to_path_buf()).ok().and_then(|p| AbsPathBuf::try_from(p).ok());
        path.is_some_and(|p| self.vfs.file_id(&p.into()).is_some())
    }

    /// Counts the expressions of a body that have no known type: rust-analyzer says nothing about an error there.
    fn body(&self, sema: &Semantics<'_, RootDatabase>, body: DefWithBody, package: &str, report: &mut Report, seen: &mut BTreeSet<String>) {
        let db = sema.db;
        let Ok(id) = DefWithBodyId::try_from(body) else { return };
        let (store, map) = Body::with_source_map(db, id);
        let inferred = InferenceResult::of(db, id);
        report.counts.bodies += 1;
        let mut unknown = 0;
        let mut first: Option<Place> = None;
        for (expr, ty) in inferred.expression_types() {
            report.counts.expressions += 1;
            if !ty.references_non_lt_error() {
                continue;
            }
            unknown += 1;
            if let Ok(source) = map.expr_syntax(expr) {
                let at = sema.diagnostics_display_range(source.map(|p| p.syntax_node_ptr()));
                let place = self.place(db, at.file_id, at.range);
                if first.as_ref().is_none_or(|f| (place.line, place.column) < (f.line, f.column)) {
                    first = Some(place);
                }
            }
        }
        // From the body, not the file: that goes into macro calls, as `assert!(a == b)`.
        for (expr, _) in store.exprs().filter(|(_, e)| matches!(e, Expr::BinaryOp { .. })) {
            let Ok(source) = map.expr_syntax(expr) else { continue };
            let pointer = source.map(|p| p.syntax_node_ptr());
            let node = pointer.value.to_node(&sema.parse_or_expand(pointer.file_id));
            let Some(message) = ast::BinExpr::cast(node).and_then(|e| more::operator(sema, &e)) else { continue };
            let at = sema.diagnostics_display_range(pointer);
            report.findings.push(Finding {
                place: self.place(db, at.file_id, at.range),
                code: "E0369".to_owned(),
                source: "own",
                message,
                krate: package.to_owned(),
            });
        }
        if unknown > 0 {
            report.counts.bodies_not_checked += 1;
            report.counts.expressions_unknown += unknown;
            let reason = format!("{unknown} expressions have no known type");
            if seen.insert(format!("{first:?}")) {
                let krate = Some(package.to_owned());
                report.not_checked.push(NotChecked { kind: "unknown-type", place: first, krate, reason });
            }
        }
        for (_, block) in store.blocks(db) {
            let inner: Module = block.root_module_id().into();
            for body in module_bodies(db, inner) {
                self.body(sema, body, package, report, seen);
            }
        }
    }
}

/// Drops "type annotations needed" where the same function has another error: rustc says nothing there, and here it
/// only says that the other error left a type unknown. `from` is where this module's findings start.
fn follow_ups(tree: &SyntaxNode, file: &str, from: usize, report: &mut Report) {
    let text = tree.text().to_string();
    let functions: Vec<(u32, u32)> = tree
        .descendants()
        .filter(|n| ast::Fn::can_cast(n.kind()) && !n.ancestors().skip(1).any(|a| ast::Fn::can_cast(a.kind())))
        .map(|n| {
            let range = n.text_range();
            (line_column(&text, range.start().into()).0, line_column(&text, range.end().into()).0)
        })
        .collect();
    let found = report.findings.split_off(from);
    let other =
        |lines: (u32, u32)| found.iter().any(|f| f.code != "E0282" && f.place.file == file && (lines.0..=lines.1).contains(&f.place.line));
    let import = found.iter().any(|f| matches!(f.code.as_str(), "E0432" | "E0583") && f.place.file == file);
    let follows = |f: &Finding| {
        let lines = functions.iter().find(|l| (l.0..=l.1).contains(&f.place.line));
        f.code == "E0282" && f.place.file == file && (import || lines.is_some_and(|&l| other(l)))
    };
    let keep: Vec<Finding> = found.iter().filter(|f| !follows(f)).cloned().collect();
    report.findings.extend(keep);
}

fn add(to: &mut Counts, from: &Counts) {
    to.bodies += from.bodies;
    to.bodies_not_checked += from.bodies_not_checked;
    to.expressions += from.expressions;
    to.expressions_unknown += from.expressions_unknown;
    to.inactive += from.inactive;
}

/// The functions, constants, statics and enum discriminants of a module, its traits and its impls.
fn module_bodies(db: &RootDatabase, module: Module) -> Vec<DefWithBody> {
    let mut bodies = Vec::new();
    let assoc = |items: Vec<AssocItem>, bodies: &mut Vec<DefWithBody>| {
        for item in items {
            match item {
                AssocItem::Function(f) => bodies.push(f.into()),
                AssocItem::Const(c) => bodies.push(c.into()),
                AssocItem::TypeAlias(_) => {}
            }
        }
    };
    for def in module.declarations(db) {
        match def {
            ModuleDef::Trait(t) => assoc(t.items(db), &mut bodies),
            ModuleDef::Adt(hir::Adt::Enum(e)) => bodies.extend(e.variants(db).into_iter().map(DefWithBody::from)),
            _ => bodies.extend(def.as_def_with_body()),
        }
    }
    for imp in module.impl_defs(db) {
        assoc(imp.items(db), &mut bodies);
    }
    bodies
}

/// The crates of the packages that own `files`, and every workspace crate that uses them.
pub fn affected(loaded: &Loaded, crates: &[(Crate, CrateInfo)], files: &[PathBuf]) -> Result<Vec<(Crate, CrateInfo)>, String> {
    let db = &loaded.db;
    let sema = Semantics::new(db);
    let mut wanted = HashSet::new();
    for file in files {
        let found = loaded.vfs.iter().find(|(_, p)| p.as_path().is_some_and(|p| Path::new(p.as_str()) == file));
        let Some((id, _)) = found else { return Err(format!("{} is in no loaded crate", file.display())) };
        let mut any = false;
        for module in hir::attach_db(db, || sema.file_to_module_defs(id).collect::<Vec<_>>()) {
            any = true;
            let krate = module.krate(db);
            wanted.insert(krate);
            wanted.extend(krate.transitive_reverse_dependencies(db));
        }
        if !any {
            return Err(format!("{} is not part of any crate for this target", file.display()));
        }
    }
    Ok(crates.iter().filter(|(c, _)| wanted.contains(c)).cloned().collect())
}

/// Line and column, from 1, of a byte offset; an offset inside a character counts as its start.
fn line_column(text: &str, offset: usize) -> (u32, u32) {
    let before = &text.as_bytes()[..offset.min(text.len())];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let column = before.iter().rev().take_while(|&&b| b != b'\n').count() + 1;
    (u32::try_from(line).unwrap_or(u32::MAX), u32::try_from(column).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::line_column;

    #[test]
    fn lines_and_columns_start_at_one() {
        assert_eq!(line_column("ab\ncd", 0), (1, 1));
        assert_eq!(line_column("ab\ncd", 2), (1, 3));
        assert_eq!(line_column("ab\ncd", 4), (2, 2));
        assert_eq!(line_column("ab", 99), (1, 3));
    }
}
