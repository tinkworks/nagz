//! What is around a macro's call, which the code that the macro writes doesn't show and that a lint goes by there.

use super::bindings::names_a_constant;
use super::{absolute_paths, any_token, bare, calls, flow, options, values};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};

/// Does what is around one of `calls`, each in what the one before it writes, take the finding of `lint` on `node` at `start` away?
pub(crate) fn hides(lint: Lint, node: &SyntaxNode, start: TextSize, calls: &[SyntaxNode], config: &Config) -> bool {
    match lint {
        // `a::b::c` where the file has a module `a`.
        Lint::AbsolutePaths => calls.iter().any(|call| !absolute_paths::starts_at_a_crate(node, call, config)),
        // By itself a method looks like a function of a module.
        Lint::BoxCollection | Lint::Exit | Lint::OnlyUsedInRecursion | Lint::RcBuffer | Lint::RcMutex | Lint::SelfOnlyUsedInRecursion => {
            calls.iter().any(is_associated)
        }
        Lint::InfiniteLoop => calls.iter().any(|call| values::calls_what_never_returns(node, call)),
        // A pattern may be the name of a constant.
        Lint::ShadowReuse | Lint::ShadowSame | Lint::ShadowUnrelated => {
            let root = node.ancestors().last();
            let name = root.and_then(|root| root.token_at_offset(start).right_biased());
            name.is_none_or(|name| calls.iter().any(|call| names_a_constant(call, bare(name.text()))))
        }
        // What another macro writes in the loop may jump, and the expansion has no definition that says so.
        Lint::SingleElementLoop => flow::loops::calls_a_macro(node),
        // Nobody can call a function with a parameter of a type that has no value, and an `enum` of the file may be one.
        Lint::UnusedAsyncTraitImpl => {
            let params = ast::Fn::cast(node.clone()).and_then(|f| f.param_list());
            params.is_some_and(|params| {
                calls.iter().any(|call| {
                    let facts = options::facts::facts(call, None);
                    any_token(params.syntax(), |kind, text| kind == SyntaxKind::IDENT as u16 && facts.declares(bare(text)))
                })
            })
        }
        Lint::UseDebug => calls.iter().any(|call| calls::is_in_debug(call, None)),
        _ => false,
    }
}

/// Is `call` in the place of an item of an `impl` or a trait?
fn is_associated(call: &SyntaxNode) -> bool {
    call.parent().is_some_and(|around| around.kind() == SyntaxKind::ASSOC_ITEM_LIST)
}
