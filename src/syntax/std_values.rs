//! Lints on a value of std's that another would do better than: `mutex_atomic`, `mutex_integer`, `filetype_is_file` and `verbose_file_reads`, all of
//! clippy's `restriction` group.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass that asks for a type: a `Mutex` of a number, a `FileType`
//! or a `File`. The types are read where they are written ([`super::options::ty`]).

use super::arguments::{self, OwnMacros};
use super::calls::ends_in;
use super::constructs::is_checked;
use super::flow::peel_blocks;
use super::idioms::peel_parens;
use super::idioms::resolve::{Ns, std_path};
use super::options::facts::facts;
use super::options::ty::{Cx, Ty, path_names};
use super::scan::{Demand, wanted};
use super::scope::renames_one_of;
use super::usages::late_start;
use super::{Place, Sink, bare};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericArgs, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::FiletypeIsFile, Lint::MutexAtomic, Lint::MutexInteger, Lint::VerboseFileReads];

const ANY: Demand = Demand::of(LINTS);
const ON_MUTEXES: Demand = Demand::of(&[Lint::MutexAtomic, Lint::MutexInteger]);
const ON_CALLS: Demand = Demand::of(&[Lint::FiletypeIsFile, Lint::VerboseFileReads]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::LET_STMT | SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::STATIC)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    match node.kind() {
        SyntaxKind::METHOD_CALL_EXPR if ON_CALLS.is_there() => call(node, outside, sink),
        SyntaxKind::LET_STMT | SyntaxKind::STATIC if ON_MUTEXES.is_there() => mutex(node, outside, sink),
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's?
pub(super) fn may_matter(kind: SyntaxKind, text: &str) -> bool {
    kind == SyntaxKind::IDENT
        && match bare(text) {
            "is_file" => wanted(Lint::FiletypeIsFile),
            "read_to_end" | "read_to_string" => wanted(Lint::VerboseFileReads),
            "Mutex" => ON_MUTEXES.is_there(),
            _ => false,
        }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// `a.file_type()?.is_file()` and `file.read_to_end(&mut b)`.
fn call(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    // Most calls are of another name, and those make no node.
    let is_one = |name: &str| matches!(name, "is_file" | "read_to_end" | "read_to_string");
    if !ends_in(node, Some(SyntaxKind::NAME_REF), |name| is_one(bare(name))) {
        return;
    }
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return };
    let (Some(name), Some(receiver)) = (call.name_ref(), call.receiver().and_then(peel_parens)) else { return };
    let count = call.arg_list().map_or(0, |l| l.args().count());
    match (bare(name.text()), count) {
        ("is_file", 0) if wanted(Lint::FiletypeIsFile) && is_file_type(&receiver, outside) => {
            if is_asserted(node, outside) {
                return;
            }
            let parent = node.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR).and_then(ast::PrefixExpr::cast);
            let (start, message) = match parent.filter(|p| p.op_kind() == Some(ast::UnaryOp::Not)) {
                Some(not) => (late_start(not.syntax()), DENIES),
                None => (late_start(node), "`FileType::is_file()` only covers regular files"),
            };
            sink(Lint::FiletypeIsFile, node, start, message.into());
        }
        (name @ ("read_to_end" | "read_to_string"), 1) if wanted(Lint::VerboseFileReads) => {
            let is_a_name = matches!(&receiver, ast::Expr::PathExpr(p) if p.path().is_some_and(|p| p.qualifier().is_none()));
            if is_a_name && Cx::new(node, outside).expr(&receiver).peeled() == Ty::File {
                sink(Lint::VerboseFileReads, node, late_start(node), format!("use of `File::{name}`").into());
            }
        }
        _ => {}
    }
}

/// What is said of an `is_file` that a `!` is before.
pub(super) const DENIES: &str = "`!FileType::is_file()` only denies regular files";

/// Is `name` that of a macro of std's that looks whether its first argument is false?
fn asserts(name: &str) -> bool {
    matches!(name, "assert" | "debug_assert")
}

/// Is `node` all of what an assertion around it looks at? [`assertion`] has that.
fn is_asserted(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let whole = node.ancestors().take_while(|n| n == node || n.kind() == SyntaxKind::PAREN_EXPR).last();
    let list = whole.as_ref().and_then(SyntaxNode::parent).filter(|l| l.first_child() == whole);
    list.and_then(|l| l.parent()).is_some_and(|call| arguments::is_wrapper(&call, outside))
        && outside.and_then(|p| arguments::name_and_tree(p.call)).is_some_and(|(name, _)| asserts(bare(name.text())))
}

/// `assert!(a.is_file())`: is `call`, of the macro `name` with the arguments `tree`, an assertion of std's of only that? It writes a `!` before it, and clippy
/// reports the call. Of a `debug_assert!` it reports the `assert!` that std writes for it, in the file of std's that has that: no place of this file.
pub(super) fn assertion(
    call: &SyntaxNode,
    name: &SyntaxToken,
    tree: &SyntaxNode,
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
) -> bool {
    let is_one = bare(name.text()) == "assert"
        && wanted(Lint::FiletypeIsFile)
        && super::any_token(tree, |_, text| text == "is_file")
        && ast::MacroCall::cast(call.clone()).is_some_and(|c| arguments::is_std(&c, own));
    let Some((all, _)) = is_one.then(|| arguments::given(tree, own.year)).flatten() else { return false };
    let value = all.arg_list().and_then(|l| l.args().next()).and_then(peel_parens);
    let Some(ast::Expr::MethodCallExpr(asked)) = value else { return false };
    let is_named = asked.name_ref().is_some_and(|n| n.text() == "is_file") && asked.arg_list().is_some_and(|l| l.args().next().is_none());
    let place = Place { call, outside, format: Some(1), depth: outside.map_or(0, |p| p.depth + 1) };
    is_named && asked.receiver().and_then(peel_parens).is_some_and(|r| is_file_type(&r, Some(&place))) && is_checked(call, config, outside)
}

/// Is `value` a `FileType`, and no reference to one?
fn is_file_type(value: &ast::Expr, outside: Option<&Place<'_>>) -> bool {
    let cx = Cx::new(value.syntax(), outside).guessing_file_types();
    match cx.expr(value) {
        Ty::FileType => true,
        // What a `file_type` of an unknown type gives is taken for a `Result`, and that has no `is_file`: it is walkdir's, say, which gives the type itself.
        Ty::Result(of) => *of == Ty::FileType,
        Ty::Unknown => is_given_one(value, &cx),
        _ => false,
    }
}

/// Is `value` the parameter of a closure that a method of a `Result<FileType, _>` or an `Option<FileType>` calls with what is in it: `a.file_type().map(|t| t.is_file())`?
fn is_given_one(value: &ast::Expr, cx: &Cx<'_>) -> bool {
    let ast::Expr::PathExpr(named) = value else { return false };
    let Some(name) = named.path().filter(|p| p.qualifier().is_none()).and_then(|p| p.segment()?.name_ref()) else { return false };
    let Some(closure) = value.syntax().ancestors().find_map(ast::ClosureExpr::cast) else { return false };
    let mut params = closure.param_list().into_iter().flat_map(|l| l.params());
    let (Some(param), None) = (params.next(), params.next()) else { return false };
    let is_it = matches!(param.pat(), Some(ast::Pat::IdentPat(p)) if p.name().is_some_and(|n| bare(n.text()) == bare(name.text())));
    let call = closure.syntax().parent().and_then(|l| l.parent()).and_then(ast::MethodCallExpr::cast);
    let Some(call) = call.filter(|_| is_it && param.ty().is_none()) else { return false };
    let hands_it_on = call.name_ref().is_some_and(|n| {
        matches!(n.text(), "and_then" | "is_none_or" | "is_ok_and" | "is_some_and" | "map" | "map_or" | "map_or_default" | "map_or_else")
    });
    let of = call.receiver().filter(|_| hands_it_on).map(|r| cx.expr(&r));
    matches!(of, Some(Ty::Option(of) | Ty::Result(of) | Ty::Sure(of)) if *of == Ty::FileType)
}

/// The lint on a `Mutex` of a type that an atomic is there for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A `bool`, a `usize`, an `isize` or a `*mut T`.
    Atomic,
    /// Any other integer.
    Integer,
}

impl Kind {
    /// That of the type called `name`, none for one without an atomic.
    fn of(name: &str) -> Option<Kind> {
        match name {
            "bool" | "isize" | "usize" => Some(Kind::Atomic),
            "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" => Some(Kind::Integer),
            _ => None,
        }
    }
}

/// `static A: Mutex<bool> = ..;` and `let a = Mutex::new(true);`.
fn mutex(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let (ty, value) = match (ast::LetStmt::cast(node.clone()), ast::Static::cast(node.clone())) {
        (Some(l), _) => (l.ty(), l.initializer()),
        (None, Some(s)) => (s.ty(), s.body()),
        (None, None) => return,
    };
    let Some(value) = value.and_then(peel_blocks) else { return };
    let said = ty.map(|ty| guarded(&ty, outside, DEEPEST));
    let kind = match said {
        // `Mutex<_>` leaves it to the value.
        None | Some(Guarded::Left) => made_of(&value, outside),
        Some(Guarded::By(kind)) => kind,
    };
    let Some(kind) = kind else { return };
    let lint = if kind == Kind::Atomic { Lint::MutexAtomic } else { Lint::MutexInteger };
    if wanted(lint) {
        sink(lint, node, late_start(value.syntax()), "using a `Mutex` where an atomic would do".into());
    }
}

/// How many aliases one may be behind.
const DEEPEST: usize = 4;

/// What a written type says of the `Mutex` that it is.
enum Guarded {
    /// What it guards, where that has an atomic; none too for a type that is no `Mutex`.
    By(Option<Kind>),
    Left,
}

/// Is `path` std's `Mutex`?
fn is_mutex(path: &ast::Path, outside: Option<&Place<'_>>) -> bool {
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return false };
    // Most types have another name, which only an import gives this one.
    if bare(name.text()) != "Mutex" && (outside.is_some() || !renames_one_of(path.syntax(), bare(name.text()), &["Mutex"])) {
        return false;
    }
    let is_one = |p: &[String]| p == ["std", "sync", "Mutex"];
    std_path(path, Ns::Type, path.syntax(), outside, &is_one).is_some_and(|p| is_one(&p))
}

/// The first type that `path` is given.
fn argument(path: &ast::Path) -> Option<ast::Type> {
    path.segment()?.generic_arg_list()?.generic_args().find_map(|a| match a {
        ast::GenericArg::TypeArg(t) => t.ty(),
        _ => None,
    })
}

/// What the alias of the file without parameters that `path` names is of.
pub(super) fn alias(path: &ast::Path, outside: Option<&Place<'_>>) -> Option<ast::Type> {
    let names = path_names(path)?;
    let [name] = names.as_slice() else { return None };
    let facts = facts(path.syntax(), outside);
    let [one] = facts.defs.get(name)?.as_slice() else { return None };
    let alias = ast::TypeAlias::cast(one.clone()).filter(|_| !facts.foreign.contains(name) && !facts.generics.contains(name))?;
    ast::HasGenericParams::generic_param_list(&alias).is_none().then(|| alias.ty())?
}

fn guarded(ty: &ast::Type, outside: Option<&Place<'_>>, depth: usize) -> Guarded {
    let (Some(depth), Some(path)) = (depth.checked_sub(1), path_of(ty)) else { return Guarded::By(None) };
    if is_mutex(&path, outside) {
        return match argument(&path) {
            Some(ast::Type::InferType(_)) => Guarded::Left,
            Some(of) => Guarded::By(kind_of(&of, outside, depth)),
            None => Guarded::By(None),
        };
    }
    alias(&path, outside).map_or(Guarded::By(None), |ty| guarded(&ty, outside, depth))
}

/// The path that `ty` is, without the parentheses around it.
pub(super) fn path_of(ty: &ast::Type) -> Option<ast::Path> {
    match ty {
        ast::Type::ParenType(p) => path_of(&p.ty()?),
        ast::Type::PathType(p) => p.path(),
        _ => None,
    }
}

/// Which lint is on a `Mutex` of `ty`.
fn kind_of(ty: &ast::Type, outside: Option<&Place<'_>>, depth: usize) -> Option<Kind> {
    let depth = depth.checked_sub(1)?;
    if let ast::Type::PtrType(p) = ty {
        return p.mut_token().is_some().then_some(Kind::Atomic);
    }
    let path = path_of(ty)?;
    if let Some(ty) = alias(&path, outside) {
        return kind_of(&ty, outside, depth);
    }
    let names = path_names(&path)?;
    let [name] = names.as_slice() else { return None };
    Kind::of(name).filter(|_| !facts(path.syntax(), outside).declares(name))
}

/// Which lint is on `value`, where that is `Mutex::new(a)`, `Mutex::<u8>::new(a)` or `Mutex::<u8>::default()`.
fn made_of(value: &ast::Expr, outside: Option<&Place<'_>>) -> Option<Kind> {
    let ast::Expr::CallExpr(call) = value else { return None };
    let ast::Expr::PathExpr(callee) = call.expr().and_then(peel_parens)? else { return None };
    let path = callee.path()?;
    let function = path.segment()?.name_ref()?;
    if !matches!(function.text(), "default" | "from" | "new") {
        return None;
    }
    let of = path.qualifier().filter(|of| is_mutex(of, outside))?;
    match argument(&of) {
        None | Some(ast::Type::InferType(_)) if function.text() != "default" => {
            kind_of_value(&call.arg_list()?.args().next()?, outside, DEEPEST)
        }
        None => None,
        Some(ty) => kind_of(&ty, outside, DEEPEST),
    }
}

/// Which lint is on a `Mutex` of `value`, by how that is written. A number that doesn't say its type is taken for an `i32`.
fn kind_of_value(value: &ast::Expr, outside: Option<&Place<'_>>, depth: usize) -> Option<Kind> {
    let depth = depth.checked_sub(1)?;
    match peel_blocks(value.clone())? {
        ast::Expr::Literal(l) => match l.kind() {
            ast::LiteralKind::Bool(_) => Some(Kind::Atomic),
            // `1f32` is an integer to the parser.
            ast::LiteralKind::IntNumber(n) => n.suffix().map_or(Some(Kind::Integer), Kind::of),
            _ => None,
        },
        ast::Expr::PrefixExpr(p) if p.op_kind() != Some(ast::UnaryOp::Deref) => kind_of_value(&p.expr()?, outside, depth),
        ast::Expr::CastExpr(c) => kind_of(&c.ty()?, outside, depth),
        ast::Expr::BinExpr(b) => matches!(b.op_kind(), Some(ast::BinaryOp::CmpOp(_) | ast::BinaryOp::LogicOp(_))).then_some(Kind::Atomic),
        // `u8::MAX`.
        ast::Expr::PathExpr(p) => {
            let names = path_names(&p.path()?)?;
            let [ty, "MAX" | "MIN"] = names.iter().map(String::as_str).collect::<Vec<_>>()[..] else { return None };
            Kind::of(ty)
        }
        ast::Expr::MethodCallExpr(m) => {
            let is_a_length = m.name_ref()?.text() == "len" && m.arg_list()?.args().next().is_none();
            (is_a_length && !facts(m.syntax(), outside).defs.contains_key("len")).then_some(Kind::Atomic)
        }
        _ => None,
    }
}

/// What each lint of this module gets wrong ([`Lint::gap`]).
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::FiletypeIsFile => {
            "a `FileType` is known by a written type, by a method named `file_type` (one of another crate that gives something else with an `is_file` is reported) and as the parameter of a \
             closure that is given one; one that comes otherwise, from a function of another file or a pattern, is missed, and so is one in the arguments of a macro that isn't std's, or that a \
             macro writes; of `debug_assert!(a.is_file())` clippy reports a line of std's, and nagz nothing; code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::VerboseFileReads => {
            "a `File` is known by a written type or by the function of std's that opens it: one from a function of another file, a pattern or a closure's parameter is missed, and so is one in the \
             arguments of a macro that isn't std's; code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::MutexAtomic | Lint::MutexInteger => {
            "what a `Mutex` is of is read where it is written: in its type, or in `Mutex::new(..)` of a number, a `bool`, a cast or a comparison; one of a variable, or that a function gives, is \
             missed. A number that doesn't say its type is taken for an `i32`, where what is done with it later may make a `usize` of it (the other of the two lints) or a `u128` (none); one that a \
             macro writes is missed, and code under a `cfg` that nagz can't tell to be on here"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-30).

    /// The columns of `lint` in the function body `body`.
    fn columns(lint: Lint, uses: &str, body: &str) -> Vec<u32> {
        let head = "fn f(t: FileType, r: &FileType, e: DirEntry, p: &Path, f: File, h: &mut File, b: Vec<u8>) {";
        places(lint, &format!("{uses}\n{head}\n{body}\n}}")).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_file_type_that_is_asked_for_a_file_is_found() {
        let columns = |body: &str| columns(Lint::FiletypeIsFile, "use std::{fs::{self, DirEntry, File, FileType}, path::Path};", body);
        for (body, want) in [
            ("t.is_file();", vec![1]),
            ("(t).is_file();", vec![1]),
            ("!t.is_file();", vec![1]),
            ("!(t.is_file());", vec![1]),
            ("(!!t.is_file());", vec![3]),
            ("e.file_type()?.is_file();", vec![1]),
            ("e.file_type().is_file();", vec![1]),
            ("fs::metadata(p)?.file_type().is_file();", vec![1]),
            ("let x = e.file_type()?; x.is_file();", vec![25]),
            ("e.file_type().map(|t| t.is_file());", vec![23]),
            ("e.file_type().is_ok_and(|t| !t.is_file());", vec![29]),
            ("println!(\"{}\", t.is_file());", vec![16]),
            ("assert!(t.is_file());", vec![1]),
            ("assert!((t.is_file()), \"a\");", vec![1]),
            ("debug_assert!(t.is_file());", vec![]),
            ("debug_assert!(!t.is_file());", vec![15]),
            ("println!(\"{:?}\", assert!(t.is_file()));", vec![18]),
            ("assert!(!t.is_file());", vec![9]),
            ("assert!(t.is_file() && true);", vec![9]),
            ("assert_eq!(t.is_file(), true);", vec![12]),
            ("assert!(p.is_file());", vec![]),
            ("r.is_file();", vec![]),
            ("p.is_file();", vec![]),
            ("fs::metadata(p)?.is_file();", vec![]),
            ("FileType::is_file(&t);", vec![]),
            ("t.is_dir();", vec![]),
            ("ps.map(|t| t.is_file());", vec![]),
        ] {
            assert_eq!(columns(body), want, "{body}");
        }
        let text = "use std::fs::FileType;\nfn f(t: FileType) { !t.is_file() || t.is_file(); }";
        let messages: Vec<String> = found(Lint::FiletypeIsFile, text).into_iter().map(|(.., m)| m).collect();
        assert_eq!(messages, ["`!FileType::is_file()` only denies regular files", "`FileType::is_file()` only covers regular files"]);
        let text = "fn f(t: std::fs::FileType) { assert!(t.is_file()); }";
        assert_eq!(found(Lint::FiletypeIsFile, text), [(1, 30, "`!FileType::is_file()` only denies regular files".to_string())]);
        assert_eq!(places(Lint::FiletypeIsFile, "struct FileType;\nfn f(t: FileType) { t.is_file(); }"), []);
    }

    #[test]
    fn a_file_that_is_read_whole_is_found() {
        let columns = |body: &str| columns(Lint::VerboseFileReads, "use std::{fs::{self, DirEntry, File, FileType}, path::Path};", body);
        for (body, want) in [
            ("f.read_to_end(&mut b)?;", vec![1]),
            ("(h).read_to_string(&mut b);", vec![1]),
            ("let mut x = File::open(p)?; x.read_to_end(&mut b);", vec![29]),
            ("let mut x = &f; x.read_to_end(&mut b);", vec![17]),
            ("assert!(f.read_to_end(&mut b).is_ok());", vec![9]),
            ("File::open(p)?.read_to_end(&mut b);", vec![]),
            ("(&f).read_to_end(&mut b);", vec![]),
            ("f.by_ref().read_to_end(&mut b);", vec![]),
            ("let mut x = BufReader::new(f); x.read_to_end(&mut b);", vec![]),
            ("s.f.read_to_end(&mut b);", vec![]),
            ("f.read(&mut b);", vec![]),
        ] {
            assert_eq!(columns(body), want, "{body}");
        }
        let text = "fn f(mut a: std::fs::File) { a.read_to_string(b); }";
        assert_eq!(found(Lint::VerboseFileReads, text), [(1, 30, "use of `File::read_to_string`".to_string())]);
    }

    #[test]
    fn a_mutex_of_what_has_an_atomic_is_found() {
        let count = |text: &str| {
            let text = format!("use std::sync::Mutex;\ntype Id = u32;\ntype Lock = Mutex<u8>;\n{text}");
            (places(Lint::MutexAtomic, &text).len(), places(Lint::MutexInteger, &text).len())
        };
        for (ty, want) in [
            ("bool", (1, 0)),
            ("usize", (1, 0)),
            ("isize", (1, 0)),
            ("*mut u8", (1, 0)),
            ("u8", (0, 1)),
            ("i64", (0, 1)),
            ("Id", (0, 1)),
            ("u128", (0, 0)),
            ("f32", (0, 0)),
            ("*const u8", (0, 0)),
            ("()", (0, 0)),
            ("String", (0, 0)),
        ] {
            assert_eq!(count(&format!("static A: Mutex<{ty}> = a();")), want, "{ty}");
            assert_eq!(count(&format!("fn f() {{ let a: Mutex<{ty}> = a(); }}")), want, "{ty}");
            assert_eq!(count(&format!("fn f() {{ let a = Mutex::<{ty}>::default(); }}")), want, "{ty}");
        }
        for (value, want) in [
            ("1", (0, 1)),
            ("-1", (0, 1)),
            ("1usize", (1, 0)),
            ("1u128", (0, 0)),
            ("1.0", (0, 0)),
            ("1f32", (0, 0)),
            ("!true", (1, 0)),
            ("a == b", (1, 0)),
            ("a && b", (1, 0)),
            ("a as u8", (0, 1)),
            ("u8::MAX", (0, 1)),
            ("{ 1 }", (0, 1)),
            ("\"a\".len()", (1, 0)),
            ("\"a\"", (0, 0)),
            ("a", (0, 0)),
        ] {
            assert_eq!(count(&format!("fn f() {{ let a = Mutex::new({value}); }}")), want, "{value}");
            assert_eq!(count(&format!("fn f() {{ let a: Mutex<_> = Mutex::new({value}); }}")), want, "{value}");
        }
        for text in [
            "const A: Mutex<u8> = Mutex::new(1);",
            "fn f() { let a = Arc::new(Mutex::new(1)); }",
            "fn f() { let a = &Mutex::new(1); }",
            "fn f() { let a: Mutex<bool>; }",
            "fn f() { Mutex::new(1); }",
            "struct S { a: Mutex<bool> }",
        ] {
            assert_eq!(count(text), (0, 0), "{text}");
        }
        assert_eq!(count("static A: Lock = Mutex::new(1);"), (0, 1));
        assert_eq!(places(Lint::MutexInteger, "struct Mutex<T>(T);\nfn f() { let a = Mutex::new(1); }"), []);
        assert_eq!(places(Lint::MutexInteger, "use parking_lot::Mutex;\nfn f() { let a = Mutex::new(1); }"), []);
    }

    #[test]
    fn a_mutex_is_reported_at_its_value() {
        let text =
            "static A: std::sync::Mutex<bool> = { std::sync::Mutex::new(true) };\nfn f() { let a = (std::sync::Mutex::new(false)); }";
        let message = || "using a `Mutex` where an atomic would do".to_string();
        assert_eq!(found(Lint::MutexAtomic, text), [(1, 38, message()), (2, 18, message())]);
    }

    #[test]
    fn they_are_off_until_something_turns_them_on() {
        let text = "fn f() { let a = std::sync::Mutex::new(1); }";
        let count =
            |text: &str| crate::lint_source(text, &crate::Config::default()).iter().filter(|f| f.lint == Lint::MutexInteger).count();
        assert_eq!(count(text), 0);
        assert_eq!(count(&format!("#![warn(clippy::restriction)]\n{text}")), 1);
    }
}
