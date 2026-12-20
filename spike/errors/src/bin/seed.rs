//! Seeds compile errors into a copy of a workspace, in place: at most one per function, so that no seed hides or
//! causes another. It reads syntax only: choosing the places by what rust-analyzer resolves would favor it.
//!
//! `seed <phase> <per kind and package> <salt> <package dir>...`: prints one line per seed, `kind<TAB>file:line`.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use ra_ap_syntax::ast::{self, HasArgList, HasName};
use ra_ap_syntax::{AstNode, Edition, SourceFile, SyntaxNode, TextRange, TextSize};

/// Replace the text at a range.
#[derive(Clone, Debug)]
struct Edit {
    at: TextRange,
    new: String,
}

struct Seed {
    kind: &'static str,
    edit: Edit,
    /// The function or item it is in: one seed for each.
    owner: TextRange,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [phase, per, salt, dirs @ ..] = args.as_slice() else {
        eprintln!("usage: seed <expansion|names|types|items|borrows> <per kind and package> <salt> <package dir>...");
        std::process::exit(2);
    };
    let per: usize = per.parse().expect("a number");
    let mut seeds = 0;
    for dir in dirs {
        let mut files = Vec::new();
        rust_files(Path::new(dir), &mut files);
        files.sort();
        let mut all: BTreeMap<&'static str, Vec<(u64, usize, Seed)>> = BTreeMap::new();
        let mut texts = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).expect("read");
            for seed in candidates(phase, &text) {
                let mut hash = DefaultHasher::new();
                (salt, file.file_name(), usize::from(seed.edit.at.start()), seed.kind).hash(&mut hash);
                all.entry(seed.kind).or_default().push((hash.finish(), texts.len(), seed));
            }
            texts.push((file, text, Vec::<Seed>::new()));
        }
        for (kind, mut found) in all {
            found.sort_by_key(|(hash, ..)| *hash);
            let mut taken = 0;
            for (_, file, seed) in found {
                let chosen = &mut texts[file].2;
                // An import is used all over its file, so it is the file's only seed.
                let alone = |s: &Seed| matches!(s.kind, "import" | "missing-module");
                let free = chosen.iter().all(|c| c.owner.intersect(seed.owner).is_none() && !alone(c));
                if free && (!alone(&seed) || chosen.is_empty()) {
                    chosen.push(seed);
                    taken += 1;
                    if taken == per {
                        break;
                    }
                }
            }
            if taken == 0 {
                eprintln!("seed: no place for {kind} in {dir}");
            }
        }
        for (file, text, mut chosen) in texts {
            if chosen.is_empty() {
                continue;
            }
            chosen.sort_by_key(|s| s.edit.at.start());
            let (mut new, mut last) = (String::new(), TextSize::new(0));
            for seed in &chosen {
                new.push_str(&text[TextRange::new(last, seed.edit.at.start())]);
                let line = new.matches('\n').count() + 1 + usize::from(seed.edit.new.starts_with('\n'));
                println!("{}\t{}:{line}", seed.kind, file.display());
                new.push_str(&seed.edit.new);
                last = seed.edit.at.end();
                seeds += 1;
            }
            new.push_str(&text[usize::from(last)..]);
            std::fs::write(&file, new).expect("write");
        }
    }
    if seeds == 0 {
        eprintln!("seed: nothing seeded");
        std::process::exit(1);
    }
}

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("directory") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("build.rs") {
            files.push(path);
        }
    }
}

fn candidates(phase: &str, text: &str) -> Vec<Seed> {
    let tree = SourceFile::parse(text, Edition::Edition2024).tree();
    let mut seeds = Vec::new();
    if phase == "items" || phase == "expansion" {
        items(phase, tree.syntax(), &mut seeds);
        return seeds;
    }
    if phase == "types" {
        items("private", tree.syntax(), &mut seeds);
    }
    for function in tree.syntax().descendants().filter_map(ast::Fn::cast) {
        let Some(body) = function.body() else { continue };
        // Not a function inside another: its owner would be both.
        if function.syntax().ancestors().skip(1).any(|n| ast::Fn::can_cast(n.kind()) || ast::MacroCall::can_cast(n.kind())) {
            continue;
        }
        let owner = function.syntax().text_range();
        let mut add = |kind, at: TextRange, new: String| seeds.push(Seed { kind, edit: Edit { at, new }, owner });
        if function.const_token().is_none() {
            let after = body.stmt_list().and_then(|s| s.l_curly_token()).map(|t| t.text_range().end());
            let is_async = function.async_token().is_some();
            for (kind, code) in snippets(phase) {
                if let Some(after) = after.filter(|_| !is_async) {
                    add(kind, TextRange::empty(after), format!("\n{code}\n"));
                }
            }
        }
        for node in body.syntax().descendants() {
            match phase {
                "names" => names(&node, &mut add),
                "types" => types(&node, &mut add),
                "borrows" => borrows(&node, &mut add),
                _ => panic!("no phase {phase}"),
            }
        }
    }
    seeds
}

type Add<'a> = &'a mut dyn FnMut(&'static str, TextRange, String);

fn names(node: &SyntaxNode, add: Add<'_>) {
    if let Some(path) = ast::PathExpr::cast(node.clone()).and_then(|p| p.path()) {
        let Some(last) = path.segment().and_then(|s| s.name_ref()) else { return };
        match path.qualifier() {
            None if last.text() != "self" => add("value", last.syntax().text_range(), format!("{}_nagz", last.text())),
            None => {}
            Some(qualifier) => {
                if let Some(name) = qualifier.segment().and_then(|s| s.name_ref())
                    && qualifier.qualifier().is_none()
                    && !["crate", "self", "super", "Self"].contains(&name.text())
                {
                    add("qualifier", name.syntax().text_range(), format!("{}_nagz", name.text()));
                }
                let of_type = qualifier.syntax().text().to_string().rsplit("::").next().is_some_and(|s| s.starts_with(char::is_uppercase));
                let kind = if of_type { "associated-item" } else { "item-in-module" };
                add(kind, last.syntax().text_range(), format!("{}_nagz", last.text()));
            }
        }
    } else if let Some(path) = ast::PathType::cast(node.clone()).and_then(|p| p.path())
        && let (None, Some(name)) = (path.qualifier(), path.segment().and_then(|s| s.name_ref()))
        && name.text() != "Self"
    {
        add("type-in-body", name.syntax().text_range(), format!("{}_nagz", name.text()));
    }
}

fn types(node: &SyntaxNode, add: Add<'_>) {
    if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
        if let Some(name) = call.name_ref() {
            add("method", name.syntax().text_range(), format!("{}_nagz", name.text()));
        }
        arguments(call.arg_list(), add);
    } else if let Some(call) = ast::CallExpr::cast(node.clone()) {
        arguments(call.arg_list(), add);
    } else if let Some(field) = ast::FieldExpr::cast(node.clone()) {
        if let Some(name) = field.name_ref().filter(|n| !n.text().starts_with(|c: char| c.is_ascii_digit())) {
            add("field", name.syntax().text_range(), format!("{}_nagz", name.text()));
        }
    } else if let Some(record) = ast::RecordExpr::cast(node.clone()) {
        let Some(list) = record.record_expr_field_list().filter(|l| l.dotdot_token().is_none()) else { return };
        let Some(field) = list.fields().next() else { return };
        let range = field.syntax().text_range();
        let comma = u32::from(usize::from(range.end()) < usize::from(list.syntax().text_range().end()) && list.fields().count() > 1);
        add("field-left-out", TextRange::new(range.start(), range.end() + TextSize::new(comma)), String::new());
        if let (Some(name), true) = (field.name_ref(), field.colon_token().is_some()) {
            add("field-name", name.syntax().text_range(), format!("{}_nagz", name.text()));
        }
    } else if let Some(matched) = ast::MatchExpr::cast(node.clone()) {
        let arms: Vec<ast::MatchArm> = matched.match_arm_list().map(|l| l.arms().collect()).unwrap_or_default();
        let variants = arms.iter().all(|a| {
            a.guard().is_none() && a.pat().is_some_and(|p| p.syntax().text().to_string().contains("::") || p.syntax().text() == "None")
        });
        if arms.len() > 1 && variants {
            add("match-arm", arms[arms.len() - 1].syntax().text_range(), String::new());
        }
    } else if let Some(condition) = ast::IfExpr::cast(node.clone()).and_then(|i| i.condition()) {
        if !condition.syntax().descendants().any(|n| ast::LetExpr::can_cast(n.kind())) {
            add("condition", condition.syntax().text_range(), "()".to_owned());
        }
    } else if let Some(binary) = ast::BinExpr::cast(node.clone()) {
        if let (Some(rhs), Some(ast::BinaryOp::ArithOp(_))) = (binary.rhs(), binary.op_kind()) {
            add("arithmetic", rhs.syntax().text_range(), "()".to_owned());
        }
    } else if let Some(index) = ast::IndexExpr::cast(node.clone()).and_then(|i| i.index()) {
        add("index", index.syntax().text_range(), "()".to_owned());
    } else if let Some(cast) = ast::CastExpr::cast(node.clone()).and_then(|c| c.expr()) {
        add("cast", cast.syntax().text_range(), "()".to_owned());
    } else if let Some(block) = ast::BlockExpr::cast(node.clone())
        && let Some(token) = block.unsafe_token()
    {
        add("unsafe", token.text_range(), String::new());
    }
}

fn arguments(list: Option<ast::ArgList>, add: Add<'_>) {
    let Some(list) = list else { return };
    let args: Vec<ast::Expr> = list.args().collect();
    let Some(close) = list.r_paren_token() else { return };
    if let Some(last) = args.last() {
        add("argument-type", last.syntax().text_range(), "()".to_owned());
        let from = if args.len() > 1 { args[args.len() - 2].syntax().text_range().end() } else { last.syntax().text_range().start() };
        add("argument-left-out", TextRange::new(from, last.syntax().text_range().end()), String::new());
        add("argument-added", TextRange::empty(last.syntax().text_range().end()), ", ()".to_owned());
    } else {
        add("argument-added", TextRange::empty(close.text_range().start()), "()".to_owned());
    }
}

fn borrows(node: &SyntaxNode, add: Add<'_>) {
    if let Some(binding) = ast::IdentPat::cast(node.clone()) {
        if let (Some(token), None) = (binding.mut_token(), binding.ref_token()) {
            add("mut-left-out", token.text_range(), String::new());
        }
    } else if let Some(call) = ast::MethodCallExpr::cast(node.clone())
        && call.name_ref().is_some_and(|n| n.text() == "clone")
        && let Some(receiver) = call.receiver()
    {
        add("clone-left-out", TextRange::new(receiver.syntax().text_range().end(), call.syntax().text_range().end()), String::new());
    }
}

fn items(phase: &str, root: &SyntaxNode, seeds: &mut Vec<Seed>) {
    for node in root.descendants() {
        // rustc stops before type checking on a macro or an import it can't find: those have a phase of their own.
        if phase == "expansion" {
            expansion(&node, seeds);
            continue;
        }
        if node.ancestors().skip(1).any(|n| ast::Fn::can_cast(n.kind()) || ast::MacroCall::can_cast(n.kind())) {
            continue;
        }
        let owner = node.text_range();
        let mut add = |kind, at: TextRange, new: String| seeds.push(Seed { kind, edit: Edit { at, new }, owner });
        if let Some(item) = ast::Impl::cast(node.clone()) {
            if item.trait_().is_none() || phase != "items" {
                continue;
            }
            for method in item.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
                let ast::AssocItem::Fn(method) = method else { continue };
                add("impl-method-left-out", method.syntax().text_range(), String::new());
                if let Some(name) = method.name() {
                    add("impl-method-name", name.syntax().text_range(), format!("{}_nagz", name.text()));
                }
                if let Some(close) = method.param_list().and_then(|l| l.r_paren_token())
                    && method.param_list().is_some_and(|l| l.self_param().is_some() && l.params().count() == 0 && l.comma_token().is_none())
                {
                    add("impl-method-parameter", TextRange::empty(close.text_range().start()), ", _nagz: ()".to_owned());
                }
            }
        } else if let Some(function) = ast::Fn::cast(node.clone()) {
            let ty = function.param_list().and_then(|l| l.params().next()).and_then(|p| p.ty());
            if phase == "items"
                && let Some(ast::Type::PathType(ty)) = ty
                && let Some(name) = ty.path().filter(|p| p.qualifier().is_none()).and_then(|p| p.segment()).and_then(|s| s.name_ref())
            {
                add("type-in-signature", name.syntax().text_range(), format!("{}_nagz", name.text()));
            }
            for (kind, code) in snippets(phase) {
                if function.syntax().parent().is_some_and(|p| ast::SourceFile::can_cast(p.kind())) {
                    // Names of its own, or two seeds in one file would collide.
                    let n = usize::from(owner.start());
                    let code = code.replace("Nagz", &format!("Nagz{n}")).replace("nagz_", &format!("nagz{n}_"));
                    add(kind, TextRange::empty(owner.start()), format!("{code}\n"));
                }
            }
        }
    }
}

fn expansion(node: &SyntaxNode, seeds: &mut Vec<Seed>) {
    let outer = node.ancestors().filter(|n| ast::Fn::can_cast(n.kind())).last().unwrap_or_else(|| node.clone());
    let owner = outer.text_range();
    let mut add = |kind, at: TextRange, new: String| seeds.push(Seed { kind, edit: Edit { at, new }, owner });
    if let Some(item) = ast::Use::cast(node.clone()) {
        let leaf = item.use_tree().and_then(|t| match t.use_tree_list() {
            Some(list) => list.use_trees().next(),
            None => Some(t),
        });
        if let Some(name) = leaf.and_then(|l| l.path()).and_then(|p| p.segment()).and_then(|s| s.name_ref())
            && name.text() != "self"
        {
            add("import", name.syntax().text_range(), format!("{}_nagz", name.text()));
        }
        if node.parent().is_some_and(|p| ast::SourceFile::can_cast(p.kind())) {
            add("missing-module", TextRange::empty(owner.start()), "mod nagz_missing;\n".to_owned());
        }
    } else if let Some(mac) = ast::MacroCall::cast(node.clone())
        && let Some(name) = mac.path().and_then(|p| p.segment()).and_then(|s| s.name_ref())
    {
        add("macro-name", name.syntax().text_range(), format!("{}_nagz", name.text()));
    }
}

/// Codes a small change to simee's own code doesn't give: these go in front of a function's body, or of an item.
fn snippets(phase: &str) -> &'static [(&'static str, &'static str)] {
    match phase {
        "types" => &[
            (
                "s-private-field",
                "{ mod nagz { pub struct S { a: u8 } pub fn s() -> S { S { a: 1 } } impl S { pub fn g(&self) -> u8 { self.a } } } let s = nagz::s(); let _ = s.g(); let _ = s.a; }",
            ),
            ("s-trait-bound", "{ struct Nagz; fn show<T: std::fmt::Display>(_: T) {} show(Nagz); }"),
            ("s-format-bound", "{ struct Nagz; let _ = format!(\"{}\", Nagz); }"),
            ("s-question-mark", "{ fn nagz() { let _: u8 = \"1\".parse::<u8>()?; } nagz(); }"),
            ("s-collect", "{ let _: Vec<u8> = [\"a\"].iter().collect(); }"),
            ("s-send", "{ fn send<T: Send>(_: T) {} send(std::rc::Rc::new(1u8)); }"),
            ("s-unsized", "{ let _: [u8] = *(&[1u8][..]); }"),
            ("s-annotation", "{ let _ = Vec::new(); }"),
            ("s-generic-count", "{ let _: Option<u8, u8> = None; }"),
            ("s-return-type", "{ fn nagz(a: u8) -> u8 { if a == 1 { \"one\" } else { a } } let _ = nagz(1); }"),
            ("s-missing-return", "{ fn nagz(a: u8) -> u8 { a; } let _ = nagz(1); }"),
            ("s-call-non-function", "{ let nagz = 1u8; nagz(); }"),
            ("s-deref", "{ let nagz = 1u8; let _ = *nagz; }"),
            ("s-negate", "{ let _ = -\"a\"; }"),
            ("s-compare", "{ struct Nagz; let _ = Nagz == Nagz; }"),
            ("s-compare-in-macro", "{ struct Nagz; assert!(Nagz == Nagz); }"),
            ("s-tuple-pattern", "{ let nagz = Some(1u8); if let Some(a, b) = nagz { let _ = (a, b); } }"),
            ("s-let-else", "{ let nagz: Option<u8> = None; let Some(_a) = nagz; }"),
            ("s-break", "{ let nagz = || { break; }; nagz(); }"),
            ("s-await", "{ async fn nagz() {} let _ = || nagz().await; }"),
            ("s-closure-arguments", "{ let nagz = |a: u8| a; let _ = nagz(1, 2); }"),
            ("s-object-safety", "{ trait Nagz { fn n() -> u8; } let _: Option<Box<dyn Nagz>> = None; }"),
            ("s-array-length", "{ let _: [u8; 3] = [1, 2]; }"),
            ("s-const-eval", "{ const NAGZ: u8 = 1u8 - 2; let _ = NAGZ; }"),
            ("s-trait-method-bound", "{ struct Nagz; let _ = Nagz.clone(); }"),
        ],
        "items" => &[
            ("s-duplicate", "struct NagzTwice; struct NagzTwice;"),
            (
                "s-conflicting-impls",
                "struct NagzConflict; impl Clone for NagzConflict { fn clone(&self) -> Self { NagzConflict } } impl Clone for NagzConflict { fn clone(&self) -> Self { NagzConflict } }",
            ),
            (
                "s-orphan",
                "impl std::fmt::Display for Vec<u8> { fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) } }",
            ),
            ("s-missing-lifetime", "struct NagzLifetime { a: &u8 }"),
            ("s-recursive-type", "struct NagzRecursive { a: Option<NagzRecursive> }"),
            ("s-unused-parameter", "struct NagzParameter<T>;"),
            ("s-impl-signature", "struct NagzSignature; impl Clone for NagzSignature { fn clone(&self) -> u8 { 1 } }"),
            ("s-copy", "#[derive(Clone, Copy)] struct NagzCopy { a: String }"),
            ("s-derive-bound", "struct NagzInner; #[derive(Clone)] struct NagzOuter { a: NagzInner }"),
            ("s-placeholder", "fn nagz_placeholder() -> _ { 1u8 }"),
        ],
        "private" => &[
            (
                "s-private-module",
                "mod nagz_module { mod inner { pub fn a() {} } pub fn b() { inner::a(); } } fn nagz_module_use() { nagz_module::b(); nagz_module::inner::a(); }",
            ),
            (
                "s-private-function",
                "mod nagz_function { fn a() {} pub fn b() { a(); } } fn nagz_function_use() { nagz_function::b(); nagz_function::a(); }",
            ),
            (
                "s-private-method",
                "mod nagz_method { pub struct Nagz; impl Nagz { fn a(&self) {} pub fn b(&self) { self.a(); } } } fn nagz_method_use() { nagz_method::Nagz.b(); nagz_method::Nagz.a(); }",
            ),
        ],
        "borrows" => &[
            ("s-use-after-move", "{ let a = String::new(); drop(a); drop(a); }"),
            ("s-use-after-move-loop", "{ let a = vec![1u8]; for _ in 0..2 { drop(a); } }"),
            ("s-two-mutable", "{ let mut a = vec![1u8]; let b = &mut a; let c = &mut a; b.push(1); c.push(1); }"),
            ("s-mutable-while-shared", "{ let mut a = vec![1u8]; let b = &a[0]; a.push(1); let _ = *b; }"),
            ("s-move-while-borrowed", "{ let a = String::new(); let b = &a; drop(a); let _ = b.len(); }"),
            ("s-assign-while-borrowed", "{ let mut a = 1u8; let b = &a; a = 2; let _ = (*b, a); }"),
            ("s-assign-twice", "{ let a = 1u8; let _ = a; a = 2; let _ = a; }"),
            ("s-not-set", "{ let a: u8; let _b = a; }"),
            ("s-move-out-of-reference", "{ let a = &vec![String::new()]; let _b: String = a[0]; }"),
            ("s-return-reference", "{ fn nagz<'a>() -> &'a str { let a = String::new(); a.as_str() } let _ = nagz(); }"),
            ("s-does-not-live", "{ let a; { let b = 1u8; a = &b; } let _ = *a; }"),
            ("s-temporary", "{ let a: &String; a = &String::new(); let _ = a.len(); }"),
            ("s-closure-borrow", "{ let a = vec![1u8]; let _ = std::thread::spawn(|| a.len()); }"),
            ("s-not-mutable", "{ let a = vec![1u8]; a.push(2); }"),
            ("s-lifetime", "{ fn nagz<'a, 'b>(a: &'a u8, _: &'b u8) -> &'b u8 { a } let _ = nagz(&1, &2); }"),
        ],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(phase: &str, text: &str) -> Vec<&'static str> {
        candidates(phase, text).into_iter().map(|s| s.kind).filter(|k| !k.starts_with("s-")).collect()
    }

    #[test]
    fn each_phase_finds_its_places() {
        let text = "fn f(a: A) { let mut x = g(a); x.h(); m::k(); S { p: 1, q: 2 }; }";
        assert_eq!(kinds("names", text), ["value", "value", "value", "qualifier", "item-in-module"]);
        assert!(kinds("types", text).contains(&"field-left-out"));
        assert_eq!(kinds("borrows", text), ["mut-left-out"]);
        assert!(kinds("items", text).contains(&"type-in-signature"));
    }

    #[test]
    fn a_seed_in_a_nested_function_would_have_two_owners() {
        assert!(kinds("names", "fn f() { fn g() { h(); } }").iter().all(|k| *k == "value"));
        let owners: Vec<_> = candidates("names", "fn f() { fn g() { h(); } }").into_iter().map(|s| s.owner).collect();
        assert!(owners.windows(2).all(|w| w[0] == w[1]));
    }
}
