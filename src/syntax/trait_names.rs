//! Two lints of clippy's `restriction` group on the names that go with a trait: a type named `Error` that has std's trait of that name
//! (`error_impl_error`), and a parameter of a trait's function that an `impl` gives another name (`renamed_function_params`).
//!
//! Ported from `error_impl_error.rs` and `functions/renamed_function_params.rs` in clippy (rust-clippy at `rust-1.100.0`), late passes. They need
//! the trait: one of the file by what it says, and one of std's by `params-of-std.txt`, the names of the parameters that each method of std's
//! public stable traits has in the source of Rust 1.100.1 (`library/`), but for those of the `Fn` family and of
//! `std::os::wasi`. Any other trait is left alone.

use super::constructs::is_checked;
use super::options::facts::facts;
use super::scan::{Demand, names, wanted};
use super::scope::{Own, own};
use super::{Name, Place, Sink, bare, resolve, segments};
use crate::source::own_attrs;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility, VisibilityKind};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::ErrorImplError, Lint::RenamedFunctionParams];

const ANY: Demand = Demand::of(LINTS);

/// The parameters of the methods of std's traits.
const PARAMS_OF_STD: &str = include_str!("params-of-std.txt");

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::ENUM | K::IMPL | K::STRUCT | K::TYPE_ALIAS | K::UNION)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !ANY.is_there() || outside.is_some() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    match node.kind() {
        K::IMPL if wanted(Lint::RenamedFunctionParams) => renamed(node, config, sink),
        K::ENUM | K::STRUCT | K::TYPE_ALIAS | K::UNION if wanted(Lint::ErrorImplError) => error(node, sink),
        _ => {}
    }
}

/// Is the item `node` seen outside of the module that it is in?
fn is_seen_outside(node: &SyntaxNode) -> bool {
    let Some(visibility) = ast::AnyHasVisibility::cast(node.clone()).and_then(|i| i.visibility()) else { return false };
    // To an item of the crate's root `pub(crate)` says nothing. A file that no `mod` is seen to load may be the root.
    let is_below_the_root = || names().has_a_mod || node.ancestors().skip(1).any(|n| n.kind() == SyntaxKind::MODULE);
    match visibility.kind() {
        VisibilityKind::Pub | VisibilityKind::PubSuper => true,
        VisibilityKind::PubSelf => false,
        VisibilityKind::PubCrate => is_below_the_root(),
        // As `pub(crate)`.
        VisibilityKind::In(path) if path.syntax().text() == "crate" => is_below_the_root(),
        VisibilityKind::In(path) => path.syntax().text() != "self",
    }
}

/// `pub enum Error` with an `impl std::error::Error for Error`, and `pub type Error = std::io::Error`, reported at the name.
fn error(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(name) = ast::AnyHasName::cast(node.clone()).and_then(|n| n.name()).filter(|n| n.text() == "Error") else { return };
    if !is_seen_outside(node) {
        return;
    }
    let message = if let Some(alias) = ast::TypeAlias::cast(node.clone()) {
        if !alias.ty().is_some_and(|ty| is_an_error(&ty, node)) {
            return;
        }
        "exported type alias named `Error` that implements `Error`"
    } else if is_made_an_error(node, "Error") {
        "exported type named `Error` that implements `Error`"
    } else {
        return;
    };
    sink(Lint::ErrorImplError, node, name.syntax().text_range().start(), message.into());
}

/// The types of std's that a crate is likely to give the name `Error`, by the last two names of their paths. All of them are errors.
const ERRORS_OF_STD: &[&str] = &[
    "alloc::LayoutError",
    "array::TryFromSliceError",
    "cell::BorrowError",
    "cell::BorrowMutError",
    "char::CharTryFromError",
    "char::DecodeUtf16Error",
    "char::ParseCharError",
    "char::TryFromCharError",
    "collections::TryReserveError",
    "convert::Infallible",
    "env::JoinPathsError",
    "env::VarError",
    "ffi::FromBytesUntilNulError",
    "ffi::FromBytesWithNulError",
    "ffi::IntoStringError",
    "ffi::NulError",
    "fmt::Error",
    "io::Error",
    "mpsc::RecvError",
    "mpsc::RecvTimeoutError",
    "mpsc::SendError",
    "mpsc::TryRecvError",
    "mpsc::TrySendError",
    "net::AddrParseError",
    "num::ParseFloatError",
    "num::ParseIntError",
    "num::TryFromIntError",
    "path::StripPrefixError",
    "str::ParseBoolError",
    "str::Utf8Error",
    "string::FromUtf16Error",
    "string::FromUtf8Error",
    "sync::PoisonError",
    "sync::TryLockError",
    "thread::AccessError",
    "time::SystemTimeError",
];

/// Is `path`, from a crate's name, one in std?
fn is_in_std(path: &[String]) -> bool {
    path.first().is_some_and(|krate| matches!(krate.as_str(), "alloc" | "core" | "std"))
}

/// Is `path`, from a crate's name, that of an error of std's?
pub(super) fn is_an_error_of_std(path: &[String]) -> bool {
    is_in_std(path) && path.len() > 2 && ERRORS_OF_STD.contains(&path[path.len() - 2..].join("::").as_str())
}

/// Is the type `ty`, which the alias `at` is for, an error of std's, or one of its module that is made one?
fn is_an_error(ty: &ast::Type, at: &SyntaxNode) -> bool {
    let path = match ty {
        ast::Type::NeverType(_) => return true,
        ast::Type::ParenType(p) => return p.ty().is_some_and(|ty| is_an_error(&ty, at)),
        ast::Type::PathType(p) => p.path(),
        _ => return false,
    };
    let Some(path) = path else { return false };
    match resolve(&path) {
        Name::Foreign(path) => is_an_error_of_std(&path),
        Name::Here => {
            let Some(name) = segments(&path).filter(|s| s.len() == 1).and_then(|mut s| s.pop()) else { return false };
            matches!(own(&name, at), Own::Item(item) if item.parent() == at.parent() && is_made_an_error(&item, &name))
        }
        Name::Unknown => false,
    }
}

/// Does the type `node`, which has the name `name`, get std's trait `Error`: by an `impl` beside it, or by a macro that derives it?
fn is_made_an_error(node: &SyntaxNode, name: &str) -> bool {
    let derives = |attribute: String| {
        let list = attribute.strip_prefix("derive(").and_then(|a| a.strip_suffix(')')).unwrap_or_default().to_string();
        list.split(',').any(|path| matches!(path.rsplit("::").next().map(str::trim), Some("Error" | "Snafu")))
    };
    if own_attrs(node).any(derives) {
        return true;
    }
    let Some(scope) = node.parent() else { return false };
    counted(scope.children()).filter(|n| n.kind() == SyntaxKind::IMPL).filter_map(ast::Impl::cast).any(|imp| {
        let (Some(ast::Type::PathType(of)), Some(ast::Type::PathType(ty))) = (imp.trait_(), imp.self_ty()) else { return false };
        let is_it = ty.path().and_then(|p| segments(&p)).is_some_and(|path| match path.as_slice() {
            [one] => one == name,
            [first, one] => first == "self" && one == name,
            _ => false,
        });
        is_it
            && of.path().is_some_and(|of| match resolve(&of) {
                Name::Foreign(path) => is_in_std(&path) && matches!(&path[1..], [module, of] if module == "error" && of == "Error"),
                _ => false,
            })
    })
}

/// Where a trait has the names of its parameters.
enum Trait {
    /// A line of [`PARAMS_OF_STD`].
    OfStd(&'static str),
    OfTheFile(ast::Trait),
}

/// The line of `params-of-std.txt` for the trait `path`, which is as `ops::Add`.
fn of_std(path: &str) -> Option<&'static str> {
    PARAMS_OF_STD.lines().find(|line| line.strip_prefix(path).is_some_and(|rest| rest.starts_with(' ')))
}

/// The one trait of std's named `name`, in the module `module` if the path says one, that has all the functions of `imp`, but for those of `std::io`:
/// crates without std have traits like those. The name comes from a glob or a prelude, and hardly any other trait has both.
fn by_its_functions(module: Option<&str>, name: &str, imp: &ast::Impl) -> Option<Trait> {
    let mut lines = PARAMS_OF_STD.lines().filter(|line| {
        let path = line.split(' ').next().unwrap_or_default();
        path.split_once("::").is_some_and(|(of, last)| last == name && of != "io" && module.is_none_or(|m| m == of))
    });
    let (Some(line), None) = (lines.next(), lines.next()) else { return None };
    let of = Trait::OfStd(line);
    let items = imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items());
    // One without a parameter to name isn't in the list.
    let mut named = items.filter_map(|i| match i {
        ast::AssocItem::Fn(f) if f.param_list().is_some_and(|l| l.params().next().is_some()) => Some(f),
        _ => None,
    });
    named.all(|f| f.name().is_some_and(|n| given(&of, bare(n.text())).is_some())).then_some(of)
}

/// The trait that `path` in the `impl` `node` names, if it is one of std's or of the file.
fn trait_of(path: &ast::Path, imp: &ast::Impl) -> Option<Trait> {
    let node = imp.syntax();
    match resolve(path) {
        Name::Foreign(path) if is_in_std(&path) => return of_std(&path[1..].join("::")).map(Trait::OfStd),
        Name::Foreign(_) => return None,
        Name::Here | Name::Unknown => {}
    }
    let path = segments(path)?;
    let (name, before) = path.split_last()?;
    let ups = before;
    if !ups.is_empty() {
        // `fmt::Debug`, where a macro of the file may give the name `fmt` or `core`.
        if let [module] = ups
            && !matches!(module.as_str(), "crate" | "self" | "super")
        {
            let is_own = matches!(own(module, node), Own::Item(_) | Own::Parameter);
            return if is_own { None } else { by_its_functions(Some(module), name, imp) };
        }
        // `super::T`, from the module that the `impl` is in.
        if !ups.iter().enumerate().all(|(i, up)| up == "super" || (i == 0 && up == "self")) {
            return None;
        }
        let supers = ups.iter().filter(|up| *up == "super").count();
        let is_module = |n: &SyntaxNode| {
            n.kind() == SyntaxKind::SOURCE_FILE
                || (n.kind() == SyntaxKind::ITEM_LIST && n.parent().is_some_and(|p| p.kind() == SyntaxKind::MODULE))
        };
        let module = node.ancestors().filter(is_module).nth(supers)?;
        let named = |t: &ast::Trait| t.name().is_some_and(|n| bare(n.text()) == name);
        return counted(module.children()).filter_map(ast::Trait::cast).find(named).map(Trait::OfTheFile);
    }
    match own(name, node) {
        Own::Item(item) => ast::Trait::cast(item).map(Trait::OfTheFile),
        // A name that a `use` or a glob brings in. The one trait of the file that has it is the one, unless a `use` has it from elsewhere.
        Own::Nothing { .. } | Own::Unclear => {
            let facts = facts(node, None);
            if let Some([one]) = facts.defs.get(name).map(Vec::as_slice) {
                return ast::Trait::cast(one.clone()).filter(|_| !facts.foreign.contains(name)).map(Trait::OfTheFile);
            }
            if facts.declares(name) { None } else { by_its_functions(None, name, imp) }
        }
        Own::Parameter | Own::InAMacro => None,
    }
}

/// The trait that an `impl` is of, for what it has beside the names of its parameters.
pub(super) enum Provider {
    /// One of std's public ones, as `cmp::Ord`.
    OfStd(String),
    OfTheFile(ast::Trait),
}

/// The trait that `imp` is of, if it is one of the file, or one of std's that has a method with a parameter, that is in the prelude or that is named by its path.
pub(super) fn provider_of(imp: &ast::Impl) -> Option<Provider> {
    let ast::Type::PathType(of) = imp.trait_()? else { return None };
    let path = of.path()?;
    match trait_of(&path, imp) {
        Some(Trait::OfStd(line)) => {
            // A glob may bring in another trait of the name, as typenum's own `Ord`: only the functions of the `impl` tell then.
            let is_named = matches!(resolve(&path), Name::Foreign(_));
            return line
                .split(' ')
                .next()
                .filter(|_| is_named || has_functions_of(imp, line))
                .map(|path| Provider::OfStd(path.to_string()));
        }
        Some(Trait::OfTheFile(of)) => return Some(Provider::OfTheFile(of)),
        None => {}
    }
    if let Name::Foreign(path) = resolve(&path) {
        return is_in_std(&path).then(|| Provider::OfStd(path[1..].join("::")));
    }
    // The two of the prelude that aren't in the list.
    let known = match segments(&path)?.as_slice() {
        [name] if name == "Eq" => "cmp::Eq",
        [name] if name == "ExactSizeIterator" => "iter::ExactSizeIterator",
        _ => return None,
    };
    let is_std_s = matches!(own(&known[known.rfind(':')? + 1..], imp.syntax()), Own::Nothing { globs: false });
    is_std_s.then(|| Provider::OfStd(known.to_string()))
}

/// Those functions that std's traits ask for and that have no parameter beside `self`: they are in no line of [`PARAMS_OF_STD`].
const WITHOUT_PARAMETERS: &[&str] =
    &["build_hasher", "clone", "end_bound", "fill_buf", "finish", "flush", "next", "next_back", "start_bound", "to_owned"];

/// Has `imp` a function, and is each that it has one of the trait of `line`?
fn has_functions_of(imp: &ast::Impl, line: &'static str) -> bool {
    let items = imp.assoc_item_list().into_iter().flat_map(|l| counted(l.syntax().children())).filter_map(ast::Fn::cast);
    let mut names = items.filter_map(|f| f.name()).map(|n| bare(n.text()).to_string()).peekable();
    let provided = super::provided_methods::methods_of(line.split(' ').next().unwrap_or_default()).map(|(name, _)| name);
    let provided: Vec<&str> = provided.collect();
    names.peek().is_some()
        && names.all(|name| {
            WITHOUT_PARAMETERS.contains(&name.as_str()) || functions_in(line).chain(provided.iter().copied()).any(|f| f == name)
        })
}

/// The names of the functions of the trait that `imp` is of, as far as they are known: those of a trait of std's that have a parameter beside `self`,
/// and those of one of the file that `is_there` says are there.
pub(super) fn functions_of(imp: &ast::Impl, is_there: impl Fn(&ast::Fn) -> bool) -> Vec<String> {
    let Some(ast::Type::PathType(of)) = imp.trait_() else { return Vec::new() };
    match of.path().and_then(|p| trait_of(&p, imp)) {
        Some(Trait::OfStd(line)) => functions_in(line).map(String::from).collect(),
        Some(Trait::OfTheFile(of)) => {
            let functions = of.assoc_item_list().into_iter().flat_map(|l| counted(l.syntax().children())).filter_map(ast::Fn::cast);
            functions.filter(is_there).filter_map(|f| Some(bare(f.name()?.text()).to_string())).collect()
        }
        None => Vec::new(),
    }
}

/// The names of the functions of the trait of std's `path`, which is as `clone::Clone`, that have a parameter beside `self`.
pub(super) fn functions_of_std(path: &str) -> impl Iterator<Item = &'static str> {
    of_std(path).into_iter().flat_map(functions_in)
}

fn functions_in(line: &'static str) -> impl Iterator<Item = &'static str> {
    line.split(' ').skip(1).filter_map(|function| function.split('(').next())
}

/// Does `clippy.toml` say that the parameters of the trait may have other names? Its paths start at a crate, which nothing here knows the name of.
fn is_allowed(of: &Trait, config: &Config) -> bool {
    let name = match of {
        Trait::OfStd(line) => line.split(' ').next().unwrap_or_default().to_string(),
        Trait::OfTheFile(t) => t.name().map_or_default(|n| bare(n.text()).to_string()),
    };
    config.items.allow_renamed_params_for.iter().filter_map(|path| path.split_once("::")).any(|(_, rest)| match of {
        // Those of `std::os` have more than one path.
        Trait::OfStd(_) if name.starts_with("os::") => rest.rsplit("::").next() == name.rsplit("::").next(),
        Trait::OfStd(_) => rest == name,
        Trait::OfTheFile(_) => rest.rsplit("::").next() == Some(name.as_str()),
    })
}

/// The name of a parameter, and where it is, if it is a name alone that doesn't start with a `_`.
fn name_of(param: &ast::Param) -> Option<ast::Name> {
    let mut pattern = param.pat()?;
    while let ast::Pat::ParenPat(inner) = pattern {
        pattern = inner.pat()?;
    }
    let ast::Pat::IdentPat(pattern) = pattern else { return None };
    pattern.name().filter(|n| !n.text().starts_with('_'))
}

fn params_of(function: &ast::Fn) -> impl Iterator<Item = Option<ast::Name>> + use<> {
    function.param_list().into_iter().flat_map(|l| l.params()).map(|p| name_of(&p))
}

/// The names that the trait `of` gives the parameters of its function `name`, but for `self`.
fn given(of: &Trait, name: &str) -> Option<Vec<Option<String>>> {
    match of {
        Trait::OfStd(line) => {
            let mut methods = line.split(' ').skip(1).filter_map(|m| m.strip_suffix(')')?.split_once('('));
            let (_, params) = methods.find(|(method, _)| *method == name)?;
            Some(params.split(',').map(|p| Some(p.to_string()).filter(|p| !p.starts_with('_'))).collect())
        }
        Trait::OfTheFile(t) => {
            let functions = t.assoc_item_list()?.assoc_items().filter_map(|i| match i {
                ast::AssocItem::Fn(f) => Some(f),
                _ => None,
            });
            let function = counted(functions).find(|f| f.name().is_some_and(|n| bare(n.text()) == name))?;
            Some(params_of(&function).map(|p| p.map(|n| bare(n.text()).to_string())).collect())
        }
    }
}

/// `impl Add for A { fn add(self, a: A) {} }`, where the trait has `rhs`. Each function is reported once, at the first such name.
fn renamed(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(imp) = ast::Impl::cast(node.clone()) else { return };
    let Some(ast::Type::PathType(of)) = imp.trait_() else { return };
    let functions = imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()).filter_map(|i| match i {
        ast::AssocItem::Fn(f) if params_of(&f).any(|p| p.is_some()) => Some(f),
        _ => None,
    });
    let mut functions = counted(functions).peekable();
    if functions.peek().is_none() {
        return;
    }
    let Some(of) = of.path().and_then(|p| trait_of(&p, &imp)).filter(|of| !is_allowed(of, config)) else { return };
    for function in functions {
        let Some(given) = function.name().and_then(|n| given(&of, bare(n.text()))) else { continue };
        let mut others = given
            .iter()
            .zip(params_of(&function))
            .filter_map(|(given, has)| Some((given.as_ref()?, has?)))
            .filter(|(given, has)| bare(has.text()) != given.as_str());
        let Some((_, first)) = others.next() else { continue };
        let plural = if others.next().is_some() { "s" } else { "" };
        let message = format!("renamed function parameter{plural} of trait impl");
        sink(Lint::RenamedFunctionParams, function.syntax(), first.syntax().text_range().start(), message.into());
    }
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::ErrorImplError => {
            "a type whose `impl` of std's `Error` is in another module, or is written by a macro that isn't named `Error` or `Snafu` in a `derive`, and one that a `cfg_attr` \
             derives; an alias of a type of another module or crate, but for the errors of std's; a type that derives an `Error` that isn't std's trait, which is reported; a \
             `pub(crate)` type in a file that no `mod` is seen to load; code under a `cfg` in its file that isn't known to be on here, or that a \
             `cfg_attr` gives, which is left alone; code that a macro writes"
        }
        _ => {
            "a trait of another file or of a crate that isn't std, whose parameters aren't known here; one of std's that is unstable or of `std::os::wasi`, and one of `std::io` or \
             `std::os` by a name that a glob gives; code under a `cfg` in its file that isn't known to be on here, or that a `cfg_attr` gives, which is left alone; code that a macro writes"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found as findings, places, places_with};
    use crate::{Cache, Config, Lint, Memory, lint_files};
    use std::path::PathBuf;

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-30).

    /// The places of `lint` in `text`, and what it says there.
    fn lines(lint: Lint, text: &str) -> Vec<String> {
        findings(lint, text).into_iter().map(|(line, column, message)| format!("{line}:{column} {message}")).collect()
    }

    const IS: &str = "impl std::error::Error for Error {}";

    #[test]
    fn a_type_named_error_is_found_at_its_name() {
        let found = |text: &str| places(Lint::ErrorImplError, text);
        assert_eq!(found(&format!("pub struct Error;\n{IS}")), [(1, 12)]);
        assert_eq!(found(&format!("mod a {{\npub(super) enum Error {{}}\n{IS} }}")), [(2, 17)]);
        assert_eq!(found("use std::error::Error as E;\npub struct Error<T>(T);\nimpl<T> E for Error<T> {}"), [(2, 12)]);
        assert_eq!(found("#[derive(Debug, thiserror::Error)]\npub enum Error {}"), [(2, 10)]);
        for text in [
            format!("struct Error;\n{IS}"),
            format!("mod a {{ pub(self) struct Error;\n{IS} }}"),
            "pub struct Error;".to_string(),
            "pub struct A;\nimpl std::error::Error for A {}".to_string(),
            "pub struct Error;\nimpl std::error::Error for a::Error {}".to_string(),
            "pub struct Error;\nimpl a::Error for Error {}".to_string(),
            "#[derive(Debug)]\npub struct Error;".to_string(),
        ] {
            assert_eq!(found(&text), [], "{text}");
        }
    }

    #[test]
    fn a_type_that_the_crate_sees_is_found_below_its_root() {
        let of = |visibility: &str| format!("#[derive(Debug)]\n{visibility} struct Error;\n{IS}\n");
        let found = |visibility: &str| {
            let own = of(visibility);
            let files = [
                ("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nerror_impl_error = \"warn\"\n".to_string()),
                ("src/lib.rs", format!("mod sub;\n{own}")),
                ("src/main.rs", format!("fn main() {{}}\n{own}")),
                ("src/bin/x.rs", format!("fn main() {{}}\n{own}")),
                ("src/sub.rs", own),
            ];
            let files = Memory::new(files.map(|(path, text)| (PathBuf::from(path), text.into_bytes())));
            let found = lint_files(&files, &Config::with_every_preview(), &mut Cache::default(), 1).findings;
            found.into_iter().filter(|(_, f)| f.lint == Lint::ErrorImplError).map(|(path, _)| path).collect::<Vec<_>>()
        };
        for visibility in ["pub(crate)", "pub(in crate)"] {
            assert_eq!(found(visibility), ["src/sub.rs"], "{visibility}");
        }
        assert_eq!(found("pub").len(), 4);
        assert_eq!(places(Lint::ErrorImplError, &of("pub(crate)")), []);
    }

    #[test]
    fn an_alias_named_error_is_found_when_it_is_for_an_error() {
        let count = |ty: &str| places(Lint::ErrorImplError, &format!("pub type Error = {ty};")).len();
        for ty in ["std::io::Error", "core::fmt::Error", "std::num::ParseIntError", "(std::fmt::Error)", "std::sync::PoisonError<u8>"] {
            assert_eq!(count(ty), 1, "{ty}");
        }
        for ty in ["Box<dyn std::error::Error>", "String", "a::Error", "std::io::ErrorKind", "&'static str"] {
            assert_eq!(count(ty), 0, "{ty}");
        }
        let text = "pub type Error = A;\nstruct A;\nimpl std::error::Error for A {}";
        assert_eq!(lines(Lint::ErrorImplError, text), ["1:10 exported type alias named `Error` that implements `Error`"]);
        assert_eq!(places(Lint::ErrorImplError, "impl T for A { type Error = std::fmt::Error; }"), []);
    }

    #[test]
    fn a_parameter_with_another_name_than_std_s_is_found() {
        let found = |text: &str| places(Lint::RenamedFunctionParams, text);
        assert_eq!(found("impl std::ops::Add for A { fn add(self, a: A) {} }"), [(1, 41)]);
        assert_eq!(found("use std::fmt;\nimpl fmt::Display for A { fn fmt(&self, mut a: B) {} }"), [(2, 45)]);
        assert_eq!(found("impl PartialEq for A { fn eq(&self, (a): &A) {} }"), [(1, 38)]);
        assert_eq!(found("impl Iterator for A { fn next(&mut self) {} fn nth(&mut self, a: usize) {} }"), [(1, 63)]);
        assert_eq!(found("impl std::os::fd::FromRawFd for A { unsafe fn from_raw_fd(raw: i32) -> A { A } }"), [(1, 59)]);
        assert_eq!(
            found("use std::os::unix::io::FromRawFd;\nimpl FromRawFd for A { unsafe fn from_raw_fd(raw: i32) -> A { A } }"),
            [(2, 46)]
        );
        // The names that a glob may give, by the functions that go with them.
        assert_eq!(found("use a::*;\nimpl PartialEq for A { fn eq(&self, a: &A) {} }"), [(2, 37)]);
        assert_eq!(found("use core::ops::*;\nimpl Index<u8> for A { fn index(&self, a: u8) {} }"), [(2, 40)]);
        for text in [
            "impl std::ops::Add for A { fn add(self, rhs: A) {} }",
            "impl std::ops::Add for A { fn add(self, _a: A) {} }",
            "impl std::ops::Add for A { fn add(self, _: A) {} }",
            "impl std::ops::Add for A { fn add(self, A(a): A) {} }",
            "impl a::Add for A { fn add(self, a: A) {} }",
            "impl std::os::fd::FromRawFd for A { unsafe fn from_raw_fd(fd: i32) -> A { A } }",
            "mod fmt {}\nimpl fmt::Debug for A { fn fmt(&self, a: A) {} }",
            "impl From<u8> for A { fn from(a: u8) {} }",
            "impl std::str::FromStr for A { fn from_str(a: &str) {} }",
            "use a::*;\nimpl Iterator for A { fn other(&self, a: u8) {} }",
            "use a::*;\nimpl Write for A { fn write(&self, a: u8) {} }",
            "impl A { fn add(self, a: A) {} }",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
    }

    #[test]
    fn a_parameter_with_another_name_than_the_file_s_trait_is_found() {
        let of = "trait T { fn a(&self, b: u8, c: u8); fn d((e, f): G, _h: u8) {} }\n";
        let found = |text: &str| lines(Lint::RenamedFunctionParams, &format!("{of}{text}"));
        let one = "renamed function parameter of trait impl";
        assert_eq!(found("impl T for A { fn a(&self, c: u8, b: u8) {} }"), ["2:28 renamed function parameters of trait impl"]);
        assert_eq!(found("impl T for A { fn a(&self, b: u8, d: u8) {} }"), [format!("2:35 {one}")]);
        assert_eq!(found("impl T for A { fn d(a: G, b: u8) {} }"), [""; 0]);
        assert_eq!(found("mod m { impl super::T for A { fn a(&self, b: u8, d: u8) {} } }"), [format!("2:50 {one}")]);
        assert_eq!(found("mod m { use super::*; impl T for A { fn a(&self, b: u8, d: u8) {} } }"), [format!("2:57 {one}")]);
        for text in ["impl a::T for A { fn a(&self, d: u8) {} }", "mod m { use a::T; impl T for A { fn a(&self, d: u8) {} } }"] {
            assert_eq!(found(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn clippy_toml_says_whose_parameters_may_have_other_names() {
        let count = |toml: &str, text: &str| {
            let mut config = Config::default();
            config.apply_clippy_toml(toml).expect("a valid clippy.toml");
            places_with(Lint::RenamedFunctionParams, text, config).len()
        };
        let (from, add) = ("impl From<u8> for A { fn from(a: u8) {} }", "impl std::ops::Add for A { fn add(self, a: A) {} }");
        let own = "trait T { fn a(b: u8); }\nimpl T for A { fn a(c: u8) {} }";
        for (toml, counts) in [
            ("", (0, 1, 1)),
            ("allow-renamed-params-for = []", (1, 1, 1)),
            ("allow-renamed-params-for = [\"core::ops::Add\"]", (1, 0, 1)),
            ("allow-renamed-params-for = [\"..\", \"std::ops::Add\", \"krate::T\"]", (0, 0, 0)),
        ] {
            assert_eq!((count(toml, from), count(toml, add), count(toml, own)), counts, "{toml}");
        }
    }
}
