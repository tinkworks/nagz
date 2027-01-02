//! What is around a macro's call, which the code that the macro writes doesn't show and that a lint goes by there.

use super::bindings::names_a_constant;
use super::{absolute_paths, any_token, bare, calls, flow, options, single_imports, test_module, uses, values};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};

/// Does what is around one of `calls`, each in what the one before it writes, take the finding of `lint` on `node` at `start` away?
pub(crate) fn hides(lint: Lint, node: &SyntaxNode, start: TextSize, calls: &[SyntaxNode], config: &Config) -> bool {
    match lint {
        // `a::b::c` where the file has a module `a`.
        Lint::AbsolutePaths | Lint::AllocInsteadOfCore | Lint::StdInsteadOfAlloc | Lint::StdInsteadOfCore => {
            calls.iter().any(|call| !absolute_paths::starts_at_a_crate(node, call, config))
        }
        // By itself a method looks like a function of a module.
        Lint::BoxCollection | Lint::Exit | Lint::OnlyUsedInRecursion | Lint::RcBuffer | Lint::RcMutex | Lint::SelfOnlyUsedInRecursion => {
            calls.iter().any(is_associated)
        }
        Lint::InfiniteLoop => values::may_end_around(node, calls) || calls.iter().any(|call| values::calls_what_never_returns(node, call)),
        Lint::ItemsAfterTestModule => test_module::depends_on_what_is_around(node, calls),
        // A pattern may be the name of a constant.
        Lint::ShadowReuse | Lint::ShadowSame | Lint::ShadowUnrelated => {
            let root = node.ancestors().last();
            let name = root.and_then(|root| root.token_at_offset(start).right_biased());
            name.is_none_or(|name| calls.iter().any(|call| names_a_constant(call, bare(name.text()))))
        }
        Lint::SingleComponentPathImports => single_imports::may_be_needed(node, start, calls),
        // What another macro writes in the loop may jump, and the expansion has no definition that says so.
        Lint::SingleElementLoop => flow::loops::calls_a_macro(node),
        Lint::UnusedAsync => uses::unused_async::may_be_a_value_beside(node, calls),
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
        // rustc looks at the value of a block, and the `;` after a call makes what that gives a statement.
        Lint::UnusedBraces | Lint::UnusedParens => is_the_last_value(node) && calls.iter().any(is_a_statement),
        Lint::UseDebug => calls.iter().any(|call| calls::is_in_debug(call, None)),
        _ => false,
    }
}

/// Is `call` in the place of an item of an `impl` or a trait?
fn is_associated(call: &SyntaxNode) -> bool {
    call.parent().is_some_and(|around| around.kind() == SyntaxKind::ASSOC_ITEM_LIST)
}

/// Is `node` the value that a call gives, or the one after the statements that it writes?
fn is_the_last_value(node: &SyntaxNode) -> bool {
    let list = node.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::EXPR_STMT).filter(|n| n.kind() == SyntaxKind::STMT_LIST);
    // Right in the function that is put around what the call writes.
    list.is_some_and(|list| list.ancestors().nth(3).is_some_and(|root| root.parent().is_none()))
}

/// Is there a `;` after `call`, which stands where a statement does?
fn is_a_statement(call: &SyntaxNode) -> bool {
    let statement = call.ancestors().find(|n| n.kind() == SyntaxKind::EXPR_STMT);
    let is_it = |n: &SyntaxNode| n.text_range().start() == call.text_range().start();
    statement.filter(is_it).is_some_and(|n| n.last_token().is_some_and(|t| t.kind() == SyntaxKind::SEMICOLON))
}
