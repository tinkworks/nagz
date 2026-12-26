//! The suggestions on types.

use super::{Applicability, At, Suggestion, edit, maybe, unsure};
use ra_ap_syntax::SyntaxKind;
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs};

fn peeled(mut ty: ast::Type) -> Option<ast::Type> {
    while let ast::Type::ParenType(p) = &ty {
        ty = p.ty()?;
    }
    Some(ty)
}

/// The reference that the finding is at, and the first type in the arguments of what it is to.
fn argument(at: &At<'_>) -> Option<(ast::RefType, ast::Type)> {
    let reference = at.outermost::<ast::RefType>()?;
    let ast::Type::PathType(to) = peeled(reference.ty()?)? else { return None };
    let args = to.path()?.segment()?.generic_arg_list()?.generic_args();
    let mut types = args.filter_map(|a| if let ast::GenericArg::TypeArg(t) = a { peeled(t.ty()?) } else { None });
    let first = types.find(|t| !matches!(t, ast::Type::InferType(_)))?;
    Some((reference, first))
}

/// `&Box<T>` as `&T`.
pub(super) fn borrowed_box(at: &At<'_>) -> Option<Suggestion> {
    let (reference, inner) = argument(at)?;
    let bounds = |list: Option<ast::TypeBoundList>| list.map_or(0, |l| l.bounds().count());
    let has_more = match &inner {
        ast::Type::DynTraitType(d) => {
            let has_lifetime = d.type_bound_list().is_some_and(|l| l.bounds().any(|b| b.lifetime().is_some()));
            has_lifetime || bounds(d.type_bound_list()) > 1
        }
        ast::Type::ImplTraitType(i) => {
            let has_more = bounds(i.type_bound_list()) > 1;
            // Clippy writes what a function returns without the parentheses that it needs.
            if has_more && inner.syntax().ancestors().any(|n| n.kind() == SyntaxKind::RET_TYPE) {
                return None;
            }
            has_more
        }
        // One without a `dyn`, before edition 2021.
        ast::Type::PathType(_) if at.config.edition < 2021 => return None,
        _ => false,
    };
    let text = at.source(inner.syntax().text_range());
    let text = if has_more { format!("({text})") } else { text.to_string() };
    let lifetime = reference.lifetime().map(|l| l.syntax().text().to_string()).filter(|l| l != "'_");
    let lifetime = lifetime.map_or_else(String::new, |l| format!("{l} "));
    let edits = vec![edit(reference.syntax().text_range(), format!("&{lifetime}{text}"))];
    unsure(Applicability::Unspecified, "consider using just `&T`", edits)
}

/// `&Option<&T>` as `Option<&T>`.
pub(super) fn option_ref(at: &At<'_>) -> Option<Suggestion> {
    let (reference, inner) = argument(at)?;
    let new = format!("Option<{}>", at.source(inner.syntax().text_range()));
    maybe("try", vec![edit(reference.syntax().text_range(), new)])
}
