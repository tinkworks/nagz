//! `panic_in_result_fn`: a `panic!` or an assertion in a function that returns a `Result`.

use super::super::arguments::OwnMacros;
use super::super::options::facts::{Facts, facts};
use super::super::{Sink, bare};
use crate::source::head_start;
use crate::syntax::scan::any_ident;
use crate::syntax::{Name, resolve};
use crate::tokens::{Names, const_context, panics, panics_in_arguments};
use crate::{Lint, source};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, WalkEvent};

/// Run the lint on the function `node`, which is in no macro's arguments.
pub(super) fn check(node: &SyntaxNode, own: &OwnMacros<'_>, sink: &mut Sink<'_>) {
    let Some(function) = ast::Fn::cast(node.clone()) else { return };
    // An `async fn` returns a future.
    if function.async_token().is_some() {
        return;
    }
    let (Some(ty), Some(body)) = (function.ret_type().and_then(|r| r.ty()), function.body()) else { return };
    // Most bodies have none, and those aren't walked.
    let may_panic = any_ident(body.syntax(), |name| panics(name).is_some());
    if may_panic && is_result(ty, &facts(node, None)) && has_panic(body.syntax(), own) {
        let message = "used `panic!()` or assertion in a function that returns `Result`";
        sink(Lint::PanicInResultFn, node, head_start(node), message.into());
    }
}

/// How many aliases of aliases are followed.
const MOST_ALIASES: usize = 8;

/// Is `ty` std's `Result`, by its name, one of std's aliases or one of the file's?
pub(in crate::syntax) fn is_result(mut ty: ast::Type, facts: &Facts) -> bool {
    for _ in 0..MOST_ALIASES {
        while let ast::Type::ParenType(p) = &ty {
            let Some(inner) = p.ty() else { return false };
            ty = inner;
        }
        let ast::Type::PathType(path) = &ty else { return false };
        let Some(path) = path.path() else { return false };
        match resolve(&path) {
            Name::Foreign(p) => {
                let p: Vec<&str> = p.iter().map(String::as_str).collect();
                return matches!(p.as_slice(), ["std" | "core", "fmt" | "io" | "result" | "thread", "Result"]);
            }
            Name::Here => {
                let Some(name) = path.segment().and_then(|s| s.name_ref()).filter(|_| path.qualifier().is_none()) else { return false };
                let name = bare(name.text());
                let Some([alias]) = facts.defs.get(name).map(Vec::as_slice) else { return false };
                let Some(next) = ast::TypeAlias::cast(alias.clone()).filter(|_| !facts.generics.contains(name)).and_then(|a| a.ty()) else {
                    return false;
                };
                ty = next;
            }
            // `use super::*` may give another `Result`, but an alias of std's leaves out one of its types.
            Name::Unknown => {
                let segment = path.segment().filter(|_| path.qualifier().is_none());
                let is_named = segment.as_ref().and_then(ast::PathSegment::name_ref).is_some_and(|n| n.text() == "Result");
                let types = segment.and_then(|s| s.generic_arg_list()).map_or(0, |l| l.generic_args().count());
                return is_named && types == 2 && !facts.declares("Result");
            }
        }
    }
    false
}

/// Does the file of `facts` have `name` for something that isn't std's `Result`, or an alias of it?
pub(in crate::syntax) fn is_another_s(name: &str, facts: &Facts) -> bool {
    let is_std_s = |item: &SyntaxNode| ast::TypeAlias::cast(item.clone()).and_then(|a| a.ty()).is_some_and(|ty| is_result(ty, facts));
    facts.foreign.contains(name) || facts.defs.get(name).is_some_and(|items| !items.iter().all(is_std_s))
}

/// Is there a panic in `body`, its closures too, that isn't in a constant or in an item of its own?
fn has_panic(body: &SyntaxNode, own: &OwnMacros<'_>) -> bool {
    let names = Names::new(own.year);
    let mut walk = body.preorder();
    while let Some(event) = walk.next() {
        let WalkEvent::Enter(node) = event else { continue };
        if ast::Item::can_cast(node.kind()) && node.kind() != SyntaxKind::MACRO_CALL || const_context(&node) == Some(true) {
            walk.skip_subtree();
            continue;
        }
        let Some(call) = ast::MacroCall::cast(node) else { continue };
        let Some(path) = call.path() else { continue };
        let name = path.segment().and_then(|s| s.name_ref());
        if name.is_some_and(|n| panics(n.text()).is_some()) && source::is_std_path(&path) && !own.defines(&call) {
            return true;
        }
        if panics_in_arguments(&call, &names, |name, at| own.defines_at(name, at)) {
            return true;
        }
    }
    false
}
