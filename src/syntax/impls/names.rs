//! A type as rustc names it in what clippy says: `m::Thing<'a, T>`, `std::string::String`. An item of the crate goes by its path from the
//! crate's root, of which a file has the part below itself: [`HERE`] stands for the other, which [`crate::module_paths`] puts there.

use super::types::{args_of, is_primitive, own_adt, single, std_type, unparen};
use crate::syntax::bare;
use crate::syntax::scope::{self, Name, Own};
use crate::syntax::std_items::Std;
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, Edition, NodeOrToken, SyntaxKind, SyntaxNode};

/// Where the path of the file's module goes, with `::` after it. No text of Rust's has it.
pub(crate) const HERE: char = '\u{1}';

/// The name of `ty`; `None` where the file doesn't settle it.
pub(crate) fn type_name(ty: &ast::Type) -> Option<String> {
    match unparen(ty.clone()) {
        ast::Type::RefType(ty) => {
            let lifetime = ty.lifetime().map_or_else(String::new, |l| format!("{} ", l.text()));
            let mutable = if ty.mut_token().is_some() { "mut " } else { "" };
            Some(format!("&{lifetime}{mutable}{}", type_name(&ty.ty()?)?))
        }
        ast::Type::TupleType(ty) => {
            let fields = ty.fields().map(|t| type_name(&t)).collect::<Option<Vec<_>>>()?;
            Some(if let [one] = fields.as_slice() { format!("({one},)") } else { format!("({})", fields.join(", ")) })
        }
        ast::Type::SliceType(ty) => Some(format!("[{}]", type_name(&ty.ty()?)?)),
        ast::Type::ArrayType(ty) => {
            let len = constant(&ty.const_arg()?.expr()?)?;
            Some(format!("[{}; {len}]", type_name(&ty.ty()?)?))
        }
        ty @ ast::Type::PathType(_) => path_name(&ty),
        _ => None,
    }
}

fn path_name(ty: &ast::Type) -> Option<String> {
    if let Some(adt) = own_adt(ty) {
        return Some(format!("{HERE}{}{}", path_in_file(&adt)?, arguments(ty, &adt)?));
    }
    let path = super::types::path_of(ty)?;
    if let Some(name) = single(&path)
        && (is_primitive(ty) || matches!(scope::own(&name, path.syntax()), Own::Parameter))
    {
        return Some(name);
    }
    // One of `alloc`'s goes by another name in a crate with `no_std`.
    if !matches!(scope::resolve(&path), Name::Foreign(at) if at.first().is_some_and(|krate| krate == "std")) {
        return None;
    }
    let (name, parameters) = match std_type(ty)? {
        Std::String => ("std::string::String", 0),
        Std::Vec => ("std::vec::Vec", 1),
        Std::Box => ("std::boxed::Box", 1),
        Std::Rc => ("std::rc::Rc", 1),
        Std::Arc => ("std::sync::Arc", 1),
        Std::HashMap => ("std::collections::HashMap", 2),
        _ => return None,
    };
    let given = args_of(&path).iter().map(argument).collect::<Option<Vec<_>>>()?;
    (given.len() == parameters).then(|| format!("{name}{}", in_brackets(&given)))
}

/// The path of the item `node` from the module that the file is.
fn path_in_file(node: &SyntaxNode) -> Option<String> {
    let name_of = |node: &SyntaxNode| Some(raw(bare(ast::AnyHasName::cast(node.clone())?.name()?.text())));
    let mut names = vec![name_of(node)?];
    for around in node.ancestors().skip(1) {
        match around.kind() {
            SyntaxKind::MODULE => names.push(name_of(&around)?),
            SyntaxKind::FN | SyntaxKind::CONST | SyntaxKind::STATIC => {
                // One of an `impl` goes by its type, and what an `async fn` has is in a closure.
                let is_free = around.parent().is_none_or(|p| p.kind() != SyntaxKind::ASSOC_ITEM_LIST);
                let is_plain = ast::Fn::cast(around.clone()).is_none_or(|f| f.async_token().is_none() && f.gen_token().is_none());
                if !is_free || !is_plain {
                    return None;
                }
                names.push(name_of(&around).unwrap_or_else(|| "_".into()));
            }
            SyntaxKind::BLOCK_EXPR if ast::BlockExpr::cast(around.clone())?.modifier().is_none() => {}
            SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST | SyntaxKind::STMT_LIST | SyntaxKind::EXPR_STMT => {}
            _ => return None,
        }
    }
    names.reverse();
    Some(names.join("::"))
}

/// `name` as rustc writes it: with an `r#` when it is a keyword.
pub(crate) fn raw(name: &str) -> String {
    if SyntaxKind::from_keyword(name, Edition::Edition2024).is_some() { format!("r#{name}") } else { name.to_string() }
}

/// The arguments of `ty`, which names `adt`: those that are the default of their parameter are left out.
fn arguments(ty: &ast::Type, adt: &SyntaxNode) -> Option<String> {
    let given = args_of(&super::types::path_of(ty)?);
    let (lifetimes, given): (Vec<_>, Vec<_>) = given.into_iter().partition(|a| matches!(a, ast::GenericArg::LifetimeArg(_)));
    let declared = ast::AnyHasGenericParams::cast(adt.clone()).and_then(|adt| adt.generic_param_list());
    let declared = declared.into_iter().flat_map(|l| l.generic_params());
    let (of_lifetimes, declared): (Vec<_>, Vec<_>) = declared.partition(|p| matches!(p, ast::GenericParam::LifetimeParam(_)));
    let mut out = match lifetimes.len() {
        0 => vec!["'_".to_string(); of_lifetimes.len()],
        n if n == of_lifetimes.len() => lifetimes.iter().map(|l| l.syntax().text().to_string()).collect(),
        _ => return None,
    };
    if given.len() > declared.len() {
        return None;
    }
    let mut given = given.iter();
    let mut at_default = false;
    let mut known: Vec<(String, String)> = Vec::new();
    for parameter in &declared {
        let default = default_of(parameter);
        let Some(arg) = given.next() else {
            default?;
            at_default = true;
            continue;
        };
        let name = argument(arg)?;
        // Only the last ones are left out.
        let is_default = match default {
            None => false,
            Some(default) => with_arguments(&name_of_default(&default)?, &known) == name,
        };
        known.push((ast::AnyHasName::cast(parameter.syntax().clone())?.name()?.text().to_string(), name.clone()));
        if is_default {
            at_default = true;
        } else if at_default {
            return None;
        } else {
            out.push(name);
        }
    }
    Some(in_brackets(&out))
}

/// What a parameter is when it isn't given.
fn default_of(parameter: &ast::GenericParam) -> Option<SyntaxNode> {
    let mut after = parameter.syntax().children_with_tokens().skip_while(|c| c.kind() != SyntaxKind::EQ);
    after.find_map(NodeOrToken::into_node)
}

fn name_of_default(default: &SyntaxNode) -> Option<String> {
    match ast::Type::cast(default.clone()) {
        Some(ty) => type_name(&ty),
        None => constant(&ast::ConstArg::cast(default.clone())?.expr()?),
    }
}

/// The type `name` with what each of the parameters in it is here.
fn with_arguments(name: &str, known: &[(String, String)]) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::new();
    let mut rest = name;
    while let Some(first) = rest.chars().next() {
        let end = rest.find(|c| is_word(c) != is_word(first)).unwrap_or(rest.len());
        let (part, after) = rest.split_at(end);
        out.push_str(known.iter().find(|(parameter, _)| parameter == part).map_or(part, |(_, is)| is));
        rest = after;
    }
    out
}

fn argument(arg: &ast::GenericArg) -> Option<String> {
    match arg {
        ast::GenericArg::TypeArg(arg) => type_name(&arg.ty()?),
        ast::GenericArg::ConstArg(arg) => constant(&arg.expr()?),
        ast::GenericArg::LifetimeArg(_) | ast::GenericArg::AssocTypeArg(_) => None,
    }
}

/// A constant that is written as rustc writes it: a number in decimals, or a `const` parameter.
fn constant(expr: &ast::Expr) -> Option<String> {
    let text = expr.syntax().text().to_string();
    let is_number = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) && (text == "0" || !text.starts_with('0'));
    let is_known = is_number
        || matches!(text.as_str(), "true" | "false")
        || matches!(expr, ast::Expr::PathExpr(_)) && matches!(scope::own(&text, expr.syntax()), Own::Parameter);
    is_known.then_some(text)
}

fn in_brackets(given: &[String]) -> String {
    if given.is_empty() { String::new() } else { format!("<{}>", given.join(", ")) }
}
