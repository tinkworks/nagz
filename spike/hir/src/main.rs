//! The tier 3 spike (tinkworks/nagz#3): two type-level lints on rust-analyzer's `ra_ap_hir`, printed the way nagz
//! prints, so `scripts/scoreboard.py`'s reader takes them.
//!
//! - `clippy::unwrap_used`: `.unwrap()` on an `Option` or a `Result`, `.unwrap_err()` on a `Result` (method or path
//!   call), not when the other side of the `Result` is uninhabited, as clippy 1.100.1's `unwrap_expect_used.rs`.
//! - `unused_must_use`: an expression statement whose value is `#[must_use]`, by its type or by the function called,
//!   as rustc's `unused.rs` in outline (ADTs, tuples, arrays, `Box`, `impl`/`dyn` of a must-use trait, closures no).
//!
//! `nagz-hir <workspace root> [--edit <file> --times N]`: loads the workspace, lints every workspace file and prints
//! the findings and the time of each phase on stderr. With `--edit`, then changes that file N times (appending a
//! comment) and re-lints the file and the files that depend on it, timing each.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use hir::{AsAssocItem, Semantics};
use ra_ap_hir as hir;
use ra_ap_hir_def as hir_def;
use ra_ap_ide_db as ide_db;
use ra_ap_load_cargo::{LoadCargoConfig, ProcMacroServerChoice, load_workspace_at};
use ra_ap_project_model::{CargoConfig, CargoFeatures, RustLibSource};
use ra_ap_syntax::{AstNode, SyntaxNode, ast, ast::HasArgList};
use ra_ap_vfs::{FileId, Vfs, VfsPath};

use ide_db::RootDatabase;
use ide_db::famous_defs::FamousDefs;

mod doclinks;
mod index;

type Finding = (String, u32, u32, &'static str, String);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(args.first().expect("usage: nagz-hir <root> [--edit <file> --times N]"));
    let root = std::fs::canonicalize(&root).expect("root");
    let edit = args.iter().position(|a| a == "--edit").map(|i| PathBuf::from(&args[i + 1]));
    let body = args.iter().any(|a| a == "--body");
    let times: usize = args.iter().position(|a| a == "--times").map_or(3, |i| args[i + 1].parse().expect("N"));

    // `--doc-links [--private-items]`: rustdoc's crates, as `cargo doc --workspace` builds them: libraries and
    // binaries, no tests, no `cfg(test)`.
    let doc_links = args.iter().any(|a| a == "--doc-links");
    let start = Instant::now();
    let cargo = CargoConfig {
        all_targets: !doc_links,
        set_test: !doc_links,
        features: CargoFeatures::Selected { features: vec![], no_default_features: false },
        sysroot: Some(RustLibSource::Discover),
        ..CargoConfig::default()
    };
    let load = LoadCargoConfig {
        load_out_dirs_from_check: true,
        with_proc_macro_server: ProcMacroServerChoice::Sysroot,
        prefill_caches: false,
        num_worker_threads: std::thread::available_parallelism().map_or(1, usize::from),
        proc_macro_processes: 1,
    };
    let (mut db, vfs, _proc) = load_workspace_at(&root, &cargo, &load, &|_| {}).expect("load");
    eprintln!("nagz-hir: load {:.2} s, peak RSS {}", start.elapsed().as_secs_f64(), peak());

    let files = workspace_files(&vfs, &root);
    if doc_links {
        let private_items = args.iter().any(|a| a == "--private-items");
        hir::attach_db(&db, || {
            let t = Instant::now();
            let sema = Semantics::new(&db);
            // Libraries and binaries: what `cargo doc` documents, not tests, examples or benches.
            let target = |f: &FileId| {
                let p = vfs.file_path(*f).to_string();
                !["/tests/", "/examples/", "/benches/"].iter().any(|d| p.contains(d))
            };
            let files: Vec<FileId> = files.iter().copied().filter(target).collect();
            let krates: Vec<hir::Crate> = files
                .iter()
                .filter_map(|&f| sema.file_to_module_def(f).map(|m| m.krate(&db)))
                .collect::<std::collections::HashSet<_>>()
                .into_iter()
                .collect();
            let exported = doclinks::Exported::of(&sema, &vfs, &krates, doclinks::doc_disabled_features(&root));
            let mut found = BTreeSet::new();
            doclinks::lint(&sema, &exported, &vfs, &root, &files, private_items, &mut found);
            eprintln!("nagz-hir: doc links {} files {:.2} s", files.len(), t.elapsed().as_secs_f64());
            eprintln!("nagz-hir: peak RSS {}", peak());
            print(&found);
        });
        return;
    }
    if args.iter().any(|a| a == "--index") {
        // nagz#9: a table of signatures, then syntax only.
        hir::attach_db(&db, || {
            let table = index::build_timed(&db);
            let sema = Semantics::new(&db);
            let t = Instant::now();
            let mut found = BTreeSet::new();
            let counts = index::lint(&sema, &table, &vfs, &root, &files, &mut found);
            eprintln!(
                "nagz-hir: index lint {} files {:.2} s; unknown: {} statements, {} unwraps",
                files.len(),
                t.elapsed().as_secs_f64(),
                counts.unknown_must_use,
                counts.unknown_unwrap
            );
            eprintln!("nagz-hir: peak RSS {}", peak());
            print(&found);
        });
        return;
    }
    let lint_start = Instant::now();
    let found = hir::attach_db(&db, || lint(&db, &vfs, &root, &files));
    eprintln!("nagz-hir: lint {} files {:.2} s", files.len(), lint_start.elapsed().as_secs_f64());
    eprintln!("nagz-hir: peak RSS {}", peak());
    print(&found);
    let warm = Instant::now();
    let again = hir::attach_db(&db, || lint(&db, &vfs, &root, &files));
    eprintln!("nagz-hir: lint again (warm db) {:.2} s, {} findings", warm.elapsed().as_secs_f64(), again.len());

    if let Some(edit) = edit {
        let path = std::fs::canonicalize(root.join(&edit)).expect("edit file");
        let vpath = VfsPath::from(ra_ap_paths::AbsPathBuf::assert_utf8(path.clone()));
        let (file, _) = vfs.file_id(&vpath).expect("file in the vfs");
        let mut text = std::fs::read_to_string(&path).expect("read");
        for n in 0..times {
            if body {
                // A change inside the first function's body: what an edit usually is.
                let at = text.find("fn ").and_then(|f| text[f..].find('{').map(|b| f + b + 1)).expect("a function");
                text.insert_str(at, &format!(" let _nagz_hir_edit = {n};"));
            } else {
                text.push_str(&format!("\nfn __nagz_hir_edit_{n}() {{}}\n"));
            }
            let mut change = hir::ChangeWithProcMacros::default();
            change.change_file(file, Some(text.clone()));
            db.apply_change(change);
            let t = Instant::now();
            let one = hir::attach_db(&db, || lint(&db, &vfs, &root, &[file]));
            let own = t.elapsed().as_secs_f64();
            let t = Instant::now();
            let all = hir::attach_db(&db, || lint(&db, &vfs, &root, &files));
            eprintln!(
                "nagz-hir: edit {n}: the file {own:.3} s ({} findings), every file after it {:.2} s ({} findings)",
                one.len(),
                t.elapsed().as_secs_f64(),
                all.len()
            );
        }
    }
}

fn peak() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmHWM")).map(|l| l.split_whitespace().nth(1).unwrap_or("?").to_owned()))
        .map_or_else(|| "?".to_owned(), |kb| format!("{:.2} GB", kb.parse::<f64>().unwrap_or(0.0) / 1_048_576.0))
}

fn workspace_files(vfs: &Vfs, root: &Path) -> Vec<FileId> {
    let target = root.join("target");
    let mut files: Vec<(String, FileId)> = vfs
        .iter()
        .filter_map(|(id, path)| {
            let p = path.as_path()?;
            let p: &Path = p.as_ref();
            (p.starts_with(root) && !p.starts_with(&target) && p.extension().is_some_and(|e| e == "rs"))
                .then(|| (p.display().to_string(), id))
        })
        .collect();
    files.sort();
    files.into_iter().map(|(_, id)| id).collect()
}

fn lint(db: &RootDatabase, vfs: &Vfs, root: &Path, files: &[FileId]) -> BTreeSet<Finding> {
    let sema = Semantics::new(db);
    let mut found = BTreeSet::new();
    for &file in files {
        let Some(module) = sema.file_to_module_def(file) else { continue };
        let famous = FamousDefs(&sema, module.krate(db));
        let tree = sema.parse_guess_edition(file);
        walk(&sema, &famous, tree.syntax(), &mut found, vfs, root, 0);
    }
    found
}

fn walk(
    sema: &Semantics<'_, RootDatabase>,
    famous: &FamousDefs<'_, '_>,
    node: &SyntaxNode,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
    depth: u32,
) {
    for n in node.descendants() {
        if let Some(call) = ast::MethodCallExpr::cast(n.clone()) {
            unwrap_method(sema, famous, &call, found, vfs, root);
        } else if let Some(call) = ast::CallExpr::cast(n.clone()) {
            unwrap_path(sema, famous, &call, found, vfs, root);
        } else if let Some(stmt) = ast::ExprStmt::cast(n.clone()) {
            must_use(sema, famous, &stmt, found, vfs, root);
        } else if let Some(mac) = ast::MacroCall::cast(n.clone()) {
            // Arguments the user wrote inside a macro call (assert!, format!, vec!) are checked by rustc and clippy:
            // expand and map back. What the macro's own definition produces maps nowhere and is skipped.
            if depth < 128
                && let Some(expanded) = sema.expand_macro_call(&mac)
            {
                walk(sema, famous, &expanded.value, found, vfs, root, depth + 1);
            }
        }
    }
}

fn report(
    sema: &Semantics<'_, RootDatabase>,
    node: &SyntaxNode,
    lint: &'static str,
    message: String,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
) {
    // rustc reports a must-use value a local macro's own definition drops at the macro call; clippy skips what a
    // macro produces.
    let range = if lint == "unused_must_use" { Some(sema.original_range(node)) } else { sema.original_range_opt(node) };
    let Some(mut range) = range else { return };
    // An expression's outer attributes (`#[cfg(unix)] call();`) are part of its node; rustc's span starts after them.
    if range.range == node.text_range()
        && let Some(first) = node.children_with_tokens().find(|e| {
            !matches!(e.kind(), ra_ap_syntax::SyntaxKind::ATTR | ra_ap_syntax::SyntaxKind::WHITESPACE | ra_ap_syntax::SyntaxKind::COMMENT)
        })
    {
        range.range = ra_ap_syntax::TextRange::new(first.text_range().start(), range.range.end());
    }
    if allowed(sema, range, lint) {
        return;
    }
    let path = vfs.file_path(range.file_id.file_id(sema.db));
    let Some(path) = path.as_path() else { return };
    let path: &Path = path.as_ref();
    let Ok(rel) = path.strip_prefix(root) else { return };
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let offset = usize::from(range.range.start());
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let col = offset - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    found.insert((rel.display().to_string(), line as u32, col as u32, lint, message));
}

/// What the attributes say about `lint` from the node at `range` outward: through its items, its file, and the `mod`
/// declarations that reach the file. The innermost attribute naming the lint decides; `cfg_attr(test, ...)` counts
/// only inside test-only code.
fn allowed(sema: &Semantics<'_, RootDatabase>, range: hir::FileRange, lint: &str) -> bool {
    let db = sema.db;
    let file = range.file_id.file_id(db);
    let tree = sema.parse_guess_edition(file);
    let Some(start) = tree.syntax().covering_element(range.range).ancestors().next() else { return false };
    let mut chain: Vec<SyntaxNode> = start.ancestors().collect();
    let mut module = sema.file_to_module_def(file);
    while let Some(m) = module {
        if let Some(decl) = m.declaration_source(db) {
            chain.extend(decl.value.syntax().ancestors());
        }
        module = m.parent(db);
    }
    let in_test = chain.iter().any(|n| {
        ast::AnyHasAttrs::cast(n.clone()).is_some_and(|a| {
            ast::HasAttrs::attrs(&a).any(|at| {
                let t = at.syntax().text().to_string().replace(' ', "");
                t.contains("cfg(test)") || t == "#[test]" || t.ends_with("::test]")
            })
        })
    });
    for n in &chain {
        let Some(owner) = ast::AnyHasAttrs::cast(n.clone()) else { continue };
        for at in ast::HasAttrs::attrs(&owner) {
            let t = at.syntax().text().to_string().replace([' ', '\n'], "");
            if !t.contains(lint) {
                continue;
            }
            let body = t.trim_start_matches("#!").trim_start_matches('#').trim_start_matches('[');
            let body = if let Some(rest) = body.strip_prefix("cfg_attr(test,") {
                if !in_test {
                    continue;
                }
                rest
            } else {
                body
            };
            if body.starts_with("allow(") || body.starts_with("expect(") {
                return true;
            }
            if body.starts_with("warn(") || body.starts_with("deny(") || body.starts_with("forbid(") {
                return false;
            }
        }
    }
    false
}

/// `Some(true)` for `Result`, `Some(false)` for `Option`, after references.
fn option_or_result(famous: &FamousDefs<'_, '_>, ty: &hir::Type<'_>) -> Option<bool> {
    let adt = ty.strip_references().as_adt()?;
    let hir::Adt::Enum(e) = adt else { return None };
    if Some(e) == famous.core_option_Option() {
        Some(false)
    } else if Some(e) == famous.core_result_Result() {
        Some(true)
    } else {
        None
    }
}

fn unwrap_check(
    sema: &Semantics<'_, RootDatabase>,
    famous: &FamousDefs<'_, '_>,
    func: hir::Function,
    receiver: &ast::Expr,
    at: &SyntaxNode,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
) {
    let db = sema.db;
    let name = func.name(db);
    let is_err = match name.as_str() {
        "unwrap" => false,
        "unwrap_err" => true,
        _ => return,
    };
    // Only the inherent methods of Option and Result, never a trait's or another type's `unwrap`.
    let Some(assoc) = func.as_assoc_item(db) else { return };
    if assoc.container_or_implemented_trait(db).is_some() {
        return;
    }
    let Some(ty) = sema.type_of_expr(receiver).map(|t| t.original) else { return };
    let kind = match option_or_result(famous, &ty) {
        Some(false) if !is_err => "an `Option`",
        Some(true) => {
            let args: Vec<_> = ty.strip_references().type_arguments().collect();
            let other = args.get(usize::from(!is_err));
            if other.is_some_and(|t| t.is_never() || is_empty_enum(db, t)) {
                return;
            }
            "a `Result`"
        }
        _ => return,
    };
    report(sema, at, "clippy::unwrap_used", format!("used `{name}()` on {kind} value", name = name.as_str()), found, vfs, root);
}

fn is_empty_enum(db: &RootDatabase, ty: &hir::Type<'_>) -> bool {
    matches!(ty.as_adt(), Some(hir::Adt::Enum(e)) if e.variants(db).is_empty())
}

fn unwrap_method(
    sema: &Semantics<'_, RootDatabase>,
    famous: &FamousDefs<'_, '_>,
    call: &ast::MethodCallExpr,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
) {
    let Some(name) = call.name_ref() else { return };
    if !matches!(name.text().to_string().as_str(), "unwrap" | "unwrap_err") {
        return;
    }
    let (Some(func), Some(receiver)) = (sema.resolve_method_call(call), call.receiver()) else { return };
    unwrap_check(sema, famous, func, &receiver, call.syntax(), found, vfs, root);
}

fn unwrap_path(
    sema: &Semantics<'_, RootDatabase>,
    famous: &FamousDefs<'_, '_>,
    call: &ast::CallExpr,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
) {
    let Some(ast::Expr::PathExpr(callee)) = call.expr() else { return };
    let Some(path) = callee.path() else { return };
    if !path.segment().and_then(|s| s.name_ref()).is_some_and(|n| matches!(n.text().to_string().as_str(), "unwrap" | "unwrap_err")) {
        return;
    }
    let Some(hir::PathResolution::Def(hir::ModuleDef::Function(func))) = sema.resolve_path(&path) else { return };
    let Some(receiver) = call.arg_list().and_then(|a| a.args().next()) else { return };
    unwrap_check(sema, famous, func, &receiver, call.syntax(), found, vfs, root);
}

fn must_use(
    sema: &Semantics<'_, RootDatabase>,
    famous: &FamousDefs<'_, '_>,
    stmt: &ast::ExprStmt,
    found: &mut BTreeSet<Finding>,
    vfs: &Vfs,
    root: &Path,
) {
    let db = sema.db;
    let Some(expr) = stmt.expr() else { return };
    // rustc's "unused comparison / arithmetic / logical / unary operation" and "unused borrow".
    let op = match &expr {
        ast::Expr::BinExpr(bin) => match bin.op_kind() {
            Some(ast::BinaryOp::LogicOp(_)) => Some("logical operation"),
            Some(ast::BinaryOp::CmpOp(_)) => Some("comparison"),
            Some(ast::BinaryOp::ArithOp(_)) => Some("arithmetic operation"),
            _ => None,
        },
        ast::Expr::PrefixExpr(p) if !matches!(p.op_kind(), Some(ast::UnaryOp::Deref)) => Some("unary operation"),
        ast::Expr::RefExpr(_) => Some("borrow"),
        _ => None,
    };
    if let Some(op) = op {
        if stmt.semicolon_token().is_some() {
            report(sema, expr.syntax(), "unused_must_use", format!("unused {op} that must be used"), found, vfs, root);
        }
        return;
    }
    // rustc checks `expr;`; a block-like statement without `;` has type `()` or doesn't compile.
    if stmt.semicolon_token().is_none() {
        return;
    }
    // A function or method marked #[must_use] (its trait's declaration too).
    let callee = match &expr {
        ast::Expr::MethodCallExpr(m) => sema.resolve_method_call(m),
        ast::Expr::CallExpr(c) => match c.expr() {
            Some(ast::Expr::PathExpr(p)) => match p.path().and_then(|p| sema.resolve_path(&p)) {
                Some(hir::PathResolution::Def(hir::ModuleDef::Function(f))) => Some(f),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    };
    if let Some(f) = callee {
        if fn_must_use(db, f) {
            report(
                sema,
                expr.syntax(),
                "unused_must_use",
                format!("unused return value of `{}` that must be used", f.name(db).as_str()),
                found,
                vfs,
                root,
            );
            return;
        }
    }
    let Some(ty) = sema.type_of_expr(&expr).map(|t| t.original) else { return };
    if let Some(what) = ty_must_use(db, famous, &ty, 0) {
        report(sema, expr.syntax(), "unused_must_use", format!("unused {what} that must be used"), found, vfs, root);
    }
}

fn is_must_use(db: &RootDatabase, owner: hir_def::AttrDefId) -> bool {
    hir_def::attrs::AttrFlags::query(db, owner).contains(hir_def::attrs::AttrFlags::IS_MUST_USE)
}

fn fn_must_use(db: &RootDatabase, f: hir::Function) -> bool {
    if let Ok(id) = hir_def::FunctionId::try_from(f)
        && is_must_use(db, id.into())
    {
        return true;
    }
    // An impl of a trait method: the trait's declaration decides too.
    if let Some(assoc) = f.as_assoc_item(db)
        && let Some(t) = assoc.implemented_trait(db)
        && let Some(decl) = t.function(db, f.name(db))
        && let Ok(id) = hir_def::FunctionId::try_from(decl)
    {
        return is_must_use(db, id.into());
    }
    false
}

fn trait_must_use(db: &RootDatabase, t: hir::Trait) -> bool {
    is_must_use(db, hir_def::TraitId::from(t).into())
}

fn ty_must_use(db: &RootDatabase, famous: &FamousDefs<'_, '_>, ty: &hir::Type<'_>, depth: u32) -> Option<String> {
    if depth > 8 || ty.is_unit() || ty.is_never() {
        return None;
    }
    if let Some(adt) = ty.as_adt() {
        // Box<T> is must-use when T is.
        if let hir::Adt::Struct(s) = adt
            && s.name(db).as_str() == "Box"
            && s.module(db).krate(db).display_name(db).is_some_and(|n| n.to_string() == "alloc")
        {
            let inner = ty.type_arguments().next()?;
            return ty_must_use(db, famous, &inner, depth + 1).map(|w| format!("boxed {w}"));
        }
        if is_must_use(db, hir_def::AdtId::from(adt).into()) {
            // rustc: Result<T, E> with an uninhabited E is not must-use unless T is.
            return Some(format!("`{}`", adt.name(db).as_str()));
        }
        return None;
    }
    if let Some(traits) = ty.as_impl_traits(db) {
        for t in traits {
            if trait_must_use(db, t) {
                return Some(format!("implementer of `{}`", t.name(db).as_str()));
            }
        }
        return None;
    }
    if let Some(t) = ty.as_dyn_trait()
        && trait_must_use(db, t)
    {
        return Some(format!("boxed `{}` trait object", t.name(db).as_str()));
    }
    let fields = ty.tuple_fields(db);
    if !fields.is_empty() {
        return fields.iter().find_map(|f| ty_must_use(db, famous, f, depth + 1));
    }
    if let Some((elem, n)) = ty.as_array(db)
        && n > 0
    {
        return ty_must_use(db, famous, &elem, depth + 1).map(|w| format!("array of {w}"));
    }
    None
}

fn print(found: &BTreeSet<Finding>) {
    for (path, line, col, lint, message) in found {
        let level = if *lint == "unused_must_use" { "error" } else { "warning" };
        println!("{level}: {message}\n  --> {path}:{line}:{col}\n   = note: `{lint}`\n");
    }
    eprintln!("nagz-hir: {} findings", found.len());
}
