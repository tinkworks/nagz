//! Lints that ask for the type of a value: `clone_on_ref_ptr`, `deref_by_slicing`, `get_unwrap`, `mem_forget`, `rest_pat_in_fully_bound_structs`,
//! `str_to_string` and `string_add` of clippy's `restriction` group, `while_float` of its `nursery` and `string_add_assign` of `pedantic`.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass. The types are read where they are written, with what
//! only [`Cx::exact`] tells: a value of another type, or of none that is known, has no finding.

use super::arguments::OwnMacros;
use super::calls::ends_in;
use super::constructs::is_checked;
use super::flow::spanless::Eq;
use super::idioms::peel_parens;
use super::idioms::resolve::{Ns, std_path};
use super::options::ty::{Cx, Keys, Length, Pointer, Ty, path_names};
use super::scan::{Demand, wanted};
use super::scope::renames_one_of;
use super::usages::late_start;
use super::{Place, Sink, bare};
use crate::source::{head_start, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericParams, HasName, HasTypeBounds};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[
    Lint::CloneOnRefPtr,
    Lint::DerefBySlicing,
    Lint::GetUnwrap,
    Lint::MemForget,
    Lint::RestPatInFullyBoundStructs,
    Lint::StrToString,
    Lint::StringAdd,
    Lint::StringAddAssign,
    Lint::WhileFloat,
];

const ANY: Demand = Demand::of(LINTS);
const ON_SUMS: Demand = Demand::of(&[Lint::StringAdd, Lint::StringAddAssign]);
const ON_METHODS: Demand = Demand::of(&[Lint::CloneOnRefPtr, Lint::GetUnwrap, Lint::StrToString]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::BIN_EXPR | K::CALL_EXPR | K::METHOD_CALL_EXPR | K::PATH_EXPR | K::RECORD_PAT | K::REF_EXPR | K::WHILE_EXPR)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    let at = At { node, own, outside };
    match node.kind() {
        K::BIN_EXPR if ON_SUMS.is_there() => at.sum(sink),
        K::CALL_EXPR if wanted(Lint::MemForget) => at.call(sink),
        K::METHOD_CALL_EXPR if ON_METHODS.is_there() => at.method(sink),
        K::PATH_EXPR if wanted(Lint::StrToString) => at.path(sink),
        K::RECORD_PAT if wanted(Lint::RestPatInFullyBoundStructs) => at.pattern(sink),
        K::REF_EXPR if wanted(Lint::DerefBySlicing) => at.slicing(sink),
        K::WHILE_EXPR if wanted(Lint::WhileFloat) => at.condition(sink),
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's?
/// `last` is the kind of the token before it.
pub(super) fn may_matter(kind: SyntaxKind, text: &str, last: SyntaxKind) -> bool {
    match kind {
        // `..`.
        SyntaxKind::DOT if last == SyntaxKind::DOT => wanted(Lint::DerefBySlicing) || wanted(Lint::RestPatInFullyBoundStructs),
        SyntaxKind::PLUS => ON_SUMS.is_there(),
        SyntaxKind::WHILE_KW => wanted(Lint::WhileFloat),
        SyntaxKind::IDENT => match bare(text) {
            "clone" => wanted(Lint::CloneOnRefPtr),
            "forget" => wanted(Lint::MemForget),
            "get" | "get_mut" => wanted(Lint::GetUnwrap),
            "to_string" => wanted(Lint::StrToString),
            _ => false,
        },
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// The node that is looked at, and where it is.
struct At<'a> {
    node: &'a SyntaxNode,
    own: &'a OwnMacros<'a>,
    outside: Option<&'a Place<'a>>,
}

/// What the end of a value does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dropped {
    Nothing,
    /// Its type has a `Drop`.
    Own,
    /// Something in it has one.
    Fields,
    Unknown,
}

impl<'a> At<'a> {
    fn cx(&self) -> Cx<'a> {
        Cx::new(self.node, self.outside).exact(self.own)
    }

    /// The expression that `node` is a part of, without the parentheses around it, which rustc no longer has.
    fn parent(&self) -> Option<SyntaxNode> {
        self.node.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR)
    }

    fn report(&self, lint: Lint, message: impl Into<std::borrow::Cow<'static, str>>, sink: &mut Sink<'_>) {
        sink(lint, self.node, late_start(self.node), message.into());
    }

    /// `a + "b"` and `a = a + "b"`.
    fn sum(&self, sink: &mut Sink<'_>) {
        use ast::{ArithOp, BinaryOp};
        let Some(sum) = ast::BinExpr::cast(self.node.clone()) else { return };
        let Some(to) = sum.lhs().and_then(peel_parens) else { return };
        match sum.op_kind() {
            Some(BinaryOp::ArithOp(ArithOp::Add)) if wanted(Lint::StringAdd) => {
                if self.cx().expr(&to) != Ty::String {
                    return;
                }
                // clippy leaves it to `string_add_assign` where that is on, which `Shadow` asks of the sum. In a macro's arguments it has the call.
                if self.outside.is_some() && wanted(Lint::StringAddAssign) && is_assigned_to_its_first_part(self.node) {
                    return;
                }
                self.report(Lint::StringAdd, "you added something to a string. Consider using `String::push_str()` instead", sink);
            }
            Some(BinaryOp::Assignment { op: None })
                if wanted(Lint::StringAddAssign) && added_to(&sum).is_some_and(|(to, _)| self.cx().expr(&to) == Ty::String) =>
            {
                let message = "you assigned the result of adding something to this string. Consider using `String::push_str()` instead";
                self.report(Lint::StringAddAssign, message, sink);
            }
            _ => {}
        }
    }

    /// `mem::forget(a)`.
    fn call(&self, sink: &mut Sink<'_>) {
        // Most calls are of another name, and those make no node.
        let is_it = |name: &str| bare(name) == "forget" || (self.outside.is_none() && renames_one_of(self.node, name, &["forget"]));
        if !ends_in(self.node, Some(SyntaxKind::PATH_EXPR), is_it) {
            return;
        }
        let Some(call) = ast::CallExpr::cast(self.node.clone()) else { return };
        let Some(ast::Expr::PathExpr(callee)) = call.expr() else { return };
        let is_forget = |p: &[String]| p == ["std", "mem", "forget"];
        let found = callee.path().and_then(|p| std_path(&p, Ns::Value, self.node, self.outside, &is_forget));
        if !found.is_some_and(|p| is_forget(&p)) {
            return;
        }
        let mut arguments = call.arg_list().into_iter().flat_map(|l| l.args());
        let (Some(value), None) = (arguments.next(), arguments.next()) else { return };
        let what = match self.dropped(&self.cx().expr(&value), DEEPEST) {
            Dropped::Own => "`Drop` type",
            Dropped::Fields => "type with `Drop` fields",
            Dropped::Nothing | Dropped::Unknown => return,
        };
        self.report(Lint::MemForget, format!("usage of `mem::forget` on {what}"), sink);
    }

    fn dropped(&self, ty: &Ty, depth: usize) -> Dropped {
        let Some(depth) = depth.checked_sub(1) else { return Dropped::Unknown };
        let within = |inner: &Ty, otherwise: Dropped| match self.dropped(inner, depth) {
            Dropped::Own | Dropped::Fields => Dropped::Fields,
            Dropped::Nothing => otherwise,
            Dropped::Unknown => Dropped::Unknown,
        };
        match ty {
            Ty::Prim | Ty::Float | Ty::Int(_) | Ty::Fn | Ty::Never | Ty::Ref(..) => Dropped::Nothing,
            Ty::Vec(_)
            | Ty::Weak
            | Ty::Keyed(_, Keys::BTreeMap | Keys::VecDeque)
            | Ty::Owner(_, Pointer::Arc | Pointer::Box | Pointer::Guard | Pointer::Rc) => Dropped::Own,
            Ty::String | Ty::PathBuf | Ty::File | Ty::DirEntry | Ty::Keyed(_, Keys::HashMap) => Dropped::Fields,
            Ty::Option(inner) | Ty::Sure(inner) | Ty::Array(inner, Length::Is(1..)) => within(inner, Dropped::Nothing),
            // The error may have one.
            Ty::Result(inner) | Ty::Lock(inner) => within(inner, Dropped::Unknown),
            Ty::Param(name) if self.may_be_any(name) => Dropped::Fields,
            Ty::Adt(name) => self.adt_dropped(name, depth),
            _ => Dropped::Unknown,
        }
    }

    /// [`At::dropped`] for the type `name` of the file.
    fn adt_dropped(&self, name: &str, depth: usize) -> Dropped {
        let cx = self.cx();
        match cx.has_a_drop(name) {
            Some(true) => return Dropped::Own,
            None => return Dropped::Unknown,
            Some(false) => {}
        }
        let Some(item) = cx.facts.adt(name).filter(|i| i.kind() != SyntaxKind::UNION) else { return Dropped::Unknown };
        let kinds = [SyntaxKind::RECORD_FIELD, SyntaxKind::TUPLE_FIELD];
        let fields = counted(item.descendants()).filter(|n| kinds.contains(&n.kind()) && !is_under_a_cfg(n));
        let inside = Cx::new(item, None).exact(self.own);
        let mut found = Dropped::Nothing;
        for field in fields {
            let ty = field.children().find_map(ast::Type::cast).map_or(Ty::Unknown, |t| inside.ty(&t).of_another_item());
            match self.dropped(&ty, depth) {
                Dropped::Own | Dropped::Fields => return Dropped::Fields,
                Dropped::Unknown => found = Dropped::Unknown,
                Dropped::Nothing => {}
            }
        }
        found
    }

    /// Is the parameter `name` one that rustc takes for a type that may have a `Drop`: one that no bound makes a `Copy`?
    fn may_be_any(&self, name: &str) -> bool {
        let around = std::iter::once(self.node).chain(std::iter::successors(self.outside, |p| p.outside).map(|p| p.call));
        let is_of_it = |p: &ast::WherePred| p.ty().is_some_and(|t| t.syntax().text() == name);
        for item in around.flat_map(SyntaxNode::ancestors).filter_map(ast::AnyHasGenericParams::cast) {
            // A method may say it of a parameter of its `impl`.
            let clauses = item.where_clause().into_iter().flat_map(|w| w.predicates()).filter(is_of_it);
            if !clauses.filter_map(|p| p.type_bound_list()).flat_map(|l| l.bounds()).all(|b| has_no_copy(&b)) {
                return false;
            }
            let params = item.generic_param_list().into_iter().flat_map(|l| l.type_or_const_params());
            let param = params.into_iter().find_map(|p| match p {
                ast::TypeOrConstParam::Type(t) if t.name().is_some_and(|n| bare(n.text()) == name) => Some(t),
                _ => None,
            });
            let Some(param) = param else { continue };
            return param.type_bound_list().into_iter().flat_map(|l| l.bounds()).all(|b| has_no_copy(&b));
        }
        false
    }

    /// `a.clone()`, `a.get(0).unwrap()` and `"a".to_string()`.
    fn method(&self, sink: &mut Sink<'_>) {
        let is_one = |name: &str| match bare(name) {
            "clone" => wanted(Lint::CloneOnRefPtr),
            "to_string" => wanted(Lint::StrToString),
            "unwrap" => wanted(Lint::GetUnwrap),
            _ => false,
        };
        if !ends_in(self.node, Some(SyntaxKind::NAME_REF), is_one) {
            return;
        }
        let Some(call) = ast::MethodCallExpr::cast(self.node.clone()) else { return };
        let (Some(name), Some(receiver)) = (call.name_ref(), call.receiver().and_then(peel_parens)) else { return };
        if call.arg_list().is_none_or(|l| l.args().next().is_some()) {
            return;
        }
        match bare(name.text()) {
            "clone" => {
                if matches!(self.cx().expr(&receiver).peeled(), Ty::Weak | Ty::Owner(_, Pointer::Arc | Pointer::Rc)) {
                    self.report(Lint::CloneOnRefPtr, "using `.clone()` on a ref-counted pointer", sink);
                }
            }
            "to_string" => {
                let cx = self.cx();
                let is_text = match cx.expr(&receiver) {
                    Ty::Ref(of, _) => *of == Ty::Str,
                    Ty::Unknown => is_given_text(&receiver, &cx),
                    _ => false,
                };
                if is_text {
                    self.report(Lint::StrToString, "`to_string()` called on a `&str`", sink);
                }
            }
            _ => self.got(&receiver, sink),
        }
    }

    /// `get.unwrap()`, for the call `get` of a `get` or a `get_mut`.
    fn got(&self, get: &ast::Expr, sink: &mut Sink<'_>) {
        let ast::Expr::MethodCallExpr(get) = get else { return };
        let Some(name) = get.name_ref().map(|n| bare(n.text()).to_string()).filter(|n| matches!(n.as_str(), "get" | "get_mut")) else {
            return;
        };
        let Some(on) = get.receiver().and_then(peel_parens).filter(|_| get.arg_list().is_some_and(|l| l.args().count() == 1)) else {
            return;
        };
        let ty = self.cx().expr(&on);
        // clippy looks through no pointer where a method gives the value.
        let is_called = matches!(on, ast::Expr::MethodCallExpr(_));
        let of = match &ty {
            Ty::Slice(_) if !is_called => "slice",
            Ty::Ref(inner, _) | Ty::Owner(inner, Pointer::Box) if !is_called && is_sliced(inner) => "slice",
            Ty::Vec(_) => "Vec",
            Ty::Keyed(_, Keys::VecDeque) => "VecDeque",
            Ty::Keyed(_, Keys::HashMap) if name == "get" => "HashMap",
            Ty::Keyed(_, Keys::BTreeMap) if name == "get" => "BTreeMap",
            _ => return,
        };
        let followed = self.parent().and_then(ast::PrefixExpr::cast).filter(|p| p.op_kind() == Some(ast::UnaryOp::Deref));
        let start = followed.map_or_else(|| late_start(self.node), |p| late_start(p.syntax()));
        sink(Lint::GetUnwrap, self.node, start, format!("called `.{name}().unwrap()` on a {of}").into());
    }

    /// `a.map(str::to_string)`.
    fn path(&self, sink: &mut Sink<'_>) {
        if !ends_in(self.node, None, |name| bare(name) == "to_string") {
            return;
        }
        let Some(list) = self.parent().and_then(ast::ArgList::cast) else { return };
        let Some(path) = ast::PathExpr::cast(self.node.clone()).and_then(|p| p.path()) else { return };
        let Some(names) = path_names(&path) else { return };
        let cx = self.cx();
        let is_of_text = match names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            ["str", _] => !cx.facts.declares("str"),
            ["ToString", _] | ["std" | "alloc", "string", "ToString", _] if !cx.facts.declares("ToString") => {
                let call = list.syntax().parent().and_then(ast::MethodCallExpr::cast);
                let is_last = list.args().last().and_then(peel_parens).is_some_and(|a| a.syntax() == self.node);
                call.is_some_and(|c| is_last && hands_on_text(&c, &cx))
            }
            _ => false,
        };
        if is_of_text {
            self.report(Lint::StrToString, "`ToString::to_string` used as `&str` to `String` converter", sink);
        }
    }

    /// `S { a, b, .. }`, where `a` and `b` are all that `S` has.
    fn pattern(&self, sink: &mut Sink<'_>) {
        let Some(pattern) = ast::RecordPat::cast(self.node.clone()) else { return };
        let Some(list) = pattern.record_pat_field_list().filter(|l| l.rest_pat().is_some()) else { return };
        // clippy asks for the type that the path is of, and `Self` is of an `impl`.
        let path = pattern.path().filter(|p| path_names(p).is_some_and(|n| n != ["Self"]));
        let Some(Ty::Adt(name)) = path.and_then(|p| self.cx().named(&p)) else { return };
        let cx = self.cx();
        let Some(item) = cx.facts.adt(&name).filter(|i| i.kind() != SyntaxKind::ENUM) else { return };
        // rustc leaves the lint out for any of the crate's own too.
        if own_attrs(item).any(|a| a.contains("non_exhaustive")) {
            return;
        }
        let kinds = [SyntaxKind::RECORD_FIELD, SyntaxKind::TUPLE_FIELD];
        let has: Vec<SyntaxNode> = item
            .children()
            .filter(|c| c.kind() != SyntaxKind::GENERIC_PARAM_LIST)
            .flat_map(|l| l.children())
            .filter(|f| kinds.contains(&f.kind()))
            .collect();
        let bound: Vec<SyntaxNode> = list.fields().map(|f| f.syntax().clone()).collect();
        if has.len() == bound.len() && !has.iter().chain(&bound).any(is_under_a_cfg) {
            let message = "unnecessary use of `..` pattern in struct binding. All fields were already bound";
            sink(Lint::RestPatInFullyBoundStructs, self.node, head_start(self.node), message.into());
        }
    }

    /// `&a[..]`.
    fn slicing(&self, sink: &mut Sink<'_>) {
        let Some(reference) = ast::RefExpr::cast(self.node.clone()).filter(|r| r.raw_token().is_none()) else { return };
        let Some(ast::Expr::IndexExpr(index)) = reference.expr().and_then(peel_parens) else { return };
        let Some(ast::Expr::RangeExpr(range)) = index.index().and_then(peel_parens) else { return };
        let is_full = ast::RangeItem::start(&range).is_none()
            && ast::RangeItem::end(&range).is_none()
            && ast::RangeItem::op_kind(&range) == Some(ast::RangeOp::Exclusive);
        let Some(base) = index.base().filter(|_| is_full) else { return };
        let ty = self.cx().expr(&base);
        let is_mut_ref = matches!(ty, Ty::Ref(_, true));
        let mut references = 0_usize;
        let mut of = &ty;
        while let Ty::Ref(inner, _) = of {
            references = references.saturating_add(1);
            of = inner;
        }
        let is_found = match of {
            // It is of the type that it was, which may be `redundant_slicing` instead.
            Ty::Slice(_) | Ty::Str => {
                references > 0 && (reference.mut_token().is_some() || is_mut_ref || references > 1 || self.is_lent_as_mut())
            }
            Ty::Vec(_) | Ty::String => true,
            Ty::Owner(inner, _) => matches!(**inner, Ty::Slice(_) | Ty::Str),
            _ => false,
        };
        if is_found {
            self.report(Lint::DerefBySlicing, "slicing when dereferencing would work", sink);
        }
    }

    /// Is a `&mut` made of the reference `node`: by a `&mut` before it, or by a method of `Read` or `BufRead`, which a slice of bytes has?
    fn is_lent_as_mut(&self) -> bool {
        const READS: &[&str] = &["read", "read_exact", "read_line", "read_to_end", "read_to_string", "read_until", "read_vectored"];
        let Some(parent) = self.parent() else { return false };
        if let Some(r) = ast::RefExpr::cast(parent.clone()) {
            return r.mut_token().is_some();
        }
        let Some(call) = ast::MethodCallExpr::cast(parent) else { return false };
        call.name_ref().is_some_and(|n| READS.contains(&bare(n.text())))
    }

    /// `while a < 1.0 {}`.
    fn condition(&self, sink: &mut Sink<'_>) {
        let Some(whole) = ast::WhileExpr::cast(self.node.clone()).and_then(|w| w.condition()).and_then(peel_parens) else { return };
        let ast::Expr::BinExpr(compared) = &whole else { return };
        let is_one = matches!(compared.op_kind(), Some(ast::BinaryOp::CmpOp(_)));
        let (Some(a), Some(b)) = (compared.lhs(), compared.rhs()) else { return };
        let cx = self.cx();
        // What is compared with a float is one, where its type isn't known.
        if is_one && matches!((cx.expr(&a), cx.expr(&b)), (Ty::Float, Ty::Float | Ty::Unknown) | (Ty::Unknown, Ty::Float)) {
            sink(Lint::WhileFloat, self.node, late_start(whole.syntax()), "while condition comparing floats".into());
        }
    }
}

/// How many types may be in one another.
const DEEPEST: usize = 8;

/// Is `field` there in some builds only?
fn is_under_a_cfg(field: &SyntaxNode) -> bool {
    own_attrs(field).any(|a| a.starts_with("cfg"))
}

/// Is `sum` the `a + b` of `a = a + b`?
pub(super) fn is_assigned_to_its_first_part(sum: &SyntaxNode) -> bool {
    let set = sum.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR).and_then(ast::BinExpr::cast);
    set.is_some_and(|set| added_to(&set).is_some_and(|(_, added)| added.syntax() == sum))
}

/// What `set` assigns to and the sum that it assigns, where it is `a = a + b`.
fn added_to(set: &ast::BinExpr) -> Option<(ast::Expr, ast::Expr)> {
    if !matches!(set.op_kind(), Some(ast::BinaryOp::Assignment { op: None })) {
        return None;
    }
    let (to, added) = (set.lhs().and_then(peel_parens)?, set.rhs().and_then(peel_parens)?);
    let ast::Expr::BinExpr(sum) = &added else { return None };
    let is_sum = matches!(sum.op_kind(), Some(ast::BinaryOp::ArithOp(ast::ArithOp::Add)));
    let first = sum.lhs().filter(|_| is_sum).and_then(peel_parens)?;
    Eq::new(true).expr(&to, &first).then_some((to, added))
}

/// Is `bound` a lifetime, `?Sized` or a trait of std's that a type that isn't `Copy` may have?
fn has_no_copy(bound: &ast::TypeBound) -> bool {
    const TRAITS: &[&str] = &[
        "Any",
        "AsMut",
        "AsRef",
        "Clone",
        "Debug",
        "Default",
        "Display",
        "Eq",
        "Error",
        "Fn",
        "FnMut",
        "FnOnce",
        "From",
        "Future",
        "Hash",
        "Into",
        "IntoIterator",
        "Iterator",
        "Ord",
        "PartialEq",
        "PartialOrd",
        "Read",
        "Send",
        "Sized",
        "Sync",
        "ToString",
        "Unpin",
        "Write",
    ];
    if bound.lifetime().is_some() {
        return true;
    }
    let Some(ast::Type::PathType(of)) = bound.ty() else { return false };
    of.path().and_then(|p| p.segment()?.name_ref()).is_some_and(|n| TRAITS.contains(&n.text()))
}

/// Is `ty` a slice, or what clippy takes for one behind a reference or a `Box`?
fn is_sliced(ty: &Ty) -> bool {
    match ty {
        Ty::Slice(_) | Ty::Vec(_) | Ty::Array(_, Length::Is(_) | Length::Some) => true,
        Ty::Ref(inner, _) | Ty::Owner(inner, Pointer::Box) => is_sliced(inner),
        _ => false,
    }
}

/// Is `value` the parameter of a closure that is given a `&str`: `a.lines().map(|l| l.to_string())`?
fn is_given_text(value: &ast::Expr, cx: &Cx<'_>) -> bool {
    let ast::Expr::PathExpr(named) = value else { return false };
    let Some(name) = named.path().filter(|p| p.qualifier().is_none()).and_then(|p| p.segment()?.name_ref()) else { return false };
    let binds = |c: &ast::ClosureExpr| {
        let mut patterns = c.param_list().into_iter().flat_map(|l| l.params()).filter_map(|p| p.pat());
        patterns.any(|p| {
            counted(p.syntax().descendants())
                .filter_map(ast::IdentPat::cast)
                .any(|i| i.name().is_some_and(|n| bare(n.text()) == bare(name.text())))
        })
    };
    let Some(closure) = value.syntax().ancestors().filter_map(ast::ClosureExpr::cast).find(binds) else { return false };
    // A pattern between the two may bind the name again.
    let between = value.syntax().ancestors().take_while(|n| n != closure.syntax());
    let may_bind = |n: SyntaxNode| match n.kind() {
        SyntaxKind::STMT_LIST => n.children().any(|s| s.kind() == SyntaxKind::LET_STMT),
        kind => matches!(kind, SyntaxKind::FOR_EXPR | SyntaxKind::IF_EXPR | SyntaxKind::MATCH_ARM | SyntaxKind::WHILE_EXPR),
    };
    if between.into_iter().any(may_bind) {
        return false;
    }
    let mut params = closure.param_list().into_iter().flat_map(|l| l.params());
    let (Some(param), None) = (params.next(), params.next()) else { return false };
    let is_whole =
        param.ty().is_none() && matches!(param.pat(), Some(ast::Pat::IdentPat(p)) if p.pat().is_none() && p.ref_token().is_none());
    let list = closure.syntax().parent().and_then(ast::ArgList::cast);
    let is_last = list.as_ref().and_then(|l| l.args().last()).is_some_and(|a| a.syntax() == closure.syntax());
    let call = list.and_then(|l| l.syntax().parent()).and_then(ast::MethodCallExpr::cast);
    is_whole && is_last && call.is_some_and(|c| hands_on_text(&c, cx))
}

/// Does the method `call` give its last argument each `&str` that its receiver has?
fn hands_on_text(call: &ast::MethodCallExpr, cx: &Cx<'_>) -> bool {
    let (Some(name), Some(of)) = (call.name_ref(), call.receiver().and_then(peel_parens)) else { return false };
    match bare(name.text()) {
        "map" => is_text_in(&of, cx, DEEPEST) || is_optional_text(&of, cx),
        "and_then" | "map_or" | "map_or_else" => is_optional_text(&of, cx),
        "flat_map" | "for_each" => is_text_in(&of, cx, DEEPEST),
        _ => false,
    }
}

fn is_optional_text(e: &ast::Expr, cx: &Cx<'_>) -> bool {
    matches!(cx.expr(e), Ty::Option(of) | Ty::Result(of) | Ty::Sure(of) if matches!(&*of, Ty::Ref(of, _) if **of == Ty::Str))
}

/// Is `e` an iterator over `&str`s, by the method of a string that gives it?
fn is_text_in(e: &ast::Expr, cx: &Cx<'_>, depth: usize) -> bool {
    let (Some(depth), ast::Expr::MethodCallExpr(call)) = (depth.checked_sub(1), e) else { return false };
    let (Some(name), Some(of)) = (call.name_ref(), call.receiver().and_then(peel_parens)) else { return false };
    match bare(name.text()) {
        "lines"
        | "matches"
        | "rmatches"
        | "rsplit"
        | "rsplit_terminator"
        | "rsplitn"
        | "split"
        | "split_ascii_whitespace"
        | "split_inclusive"
        | "split_terminator"
        | "split_whitespace"
        | "splitn" => matches!(cx.expr(&of).peeled(), Ty::Str | Ty::String),
        "filter" | "fuse" | "inspect" | "peekable" | "rev" | "skip" | "skip_while" | "step_by" | "take" | "take_while" => {
            is_text_in(&of, cx, depth)
        }
        "map" => {
            let Some(ast::Expr::PathExpr(by)) = call.arg_list().and_then(|l| l.args().next()) else { return false };
            let names = by.path().and_then(|p| path_names(&p)).unwrap_or_default();
            matches!(names.iter().map(String::as_str).collect::<Vec<_>>().as_slice(), ["str", "trim" | "trim_end" | "trim_start"])
                && is_text_in(&of, cx, depth)
        }
        _ => false,
    }
}

/// What each lint of this module gets wrong ([`Lint::gap`]).
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::CloneOnRefPtr => {
            "an `Rc`, an `Arc` or a `Weak` is known by a written type or by the function of its own that makes it: one from a function of another file, a pattern or a closure's parameter is \
             missed, and so is one that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::DerefBySlicing => {
            "a `Vec`, a `String`, a slice or a pointer to one is known by a written type or by what of std's makes it: one from a function of another file, a pattern or a closure's parameter is \
             missed, as are types of another crate and of the file with a `Deref`; so is a slice that a method with a `&mut self` is called on, but for those of `Read`, one that a \
             macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::GetUnwrap => {
            "a slice or a container is known by a written type or by what of std's makes it: one from a function of another file, a pattern or a closure's parameter is missed, and so is one that \
             a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::MemForget => {
            "a value is known by a written type or by what of std's makes it, and to have something to drop where the file or std says so: one of a type of another file or crate is missed, one \
             from a function of another file or a pattern, one whose parameter has a bound that may ask for a `Copy`, one where only a \
             parameter of a struct or of a called function has something to drop (`self` of an `impl<T> Slot<T>`, `self.0`), one that a macro writes or that is in the arguments of one that isn't \
             std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::RestPatInFullyBoundStructs => {
            "a struct of another file or crate, or one named by a path through modules, is missed, and so is one with a field under a `cfg`, a pattern that a macro writes or that is in the \
             arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::StrToString => {
            "a `&str` is known by a literal, a written type, a method of a string that gives one, or as what `lines` or a `split` gives a closure: one from a function of another file, a pattern \
             or another closure's parameter is missed, and so is `ToString::to_string` where what it is given isn't known so, what a macro writes or is given that isn't std's, and code \
             under a `cfg` that nagz can't tell to be on here"
        }
        Lint::StringAdd | Lint::StringAddAssign => {
            "a `String` is known by a written type or by what of std's makes it: one from a function of another file, a pattern or a closure's parameter is missed, and so is a sum that a macro \
             writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here; in a macro's arguments `a = a + b` is one of `string_add_assign` \
             where something in the file or its configuration turns that on, and else of `string_add`, while clippy asks for the level at the sum"
        }
        Lint::WhileFloat => {
            "a float is known by a literal, a written type, a cast, one of std's constants or a method of another: a comparison of two that aren't known so is missed, and so is one that a macro \
             writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here; one of a float with a type of another crate that can be \
             compared with it is reported"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    // The places and the answers are those of clippy 1.100.1 on the same shapes in the fixtures (2026-12-31); of what a gap names, nagz's.

    const USES: &str = "use std::{collections::{BTreeMap, HashMap, VecDeque}, mem, rc::{Rc, Weak as Old}, sync::Arc};";

    /// The columns of `lint` in the body of a function with the parameters `parameters`.
    fn columns(lint: Lint, parameters: &str, body: &str) -> Vec<u32> {
        let text = format!("{USES}\nfn f({parameters}) {{\n{body}\n}}");
        places(lint, &text).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_clone_of_a_counted_pointer_is_found() {
        let of = |ty: &str| columns(Lint::CloneOnRefPtr, &format!("a: {ty}"), "a.clone();");
        for ty in ["Rc<u8>", "Arc<str>", "&Rc<u8>", "&mut Rc<u8>", "&&Rc<u8>", "Old<u8>", "std::sync::Weak<u8>", "std::rc::Rc<u8>"] {
            assert_eq!(of(ty), [1], "{ty}");
        }
        for ty in ["Box<u8>", "Option<Rc<u8>>", "u8", "Weak<u8>", "Other<Rc<u8>>", "Vec<Rc<u8>>"] {
            assert_eq!(of(ty), [0; 0], "{ty}");
        }
        let body = |body: &str| columns(Lint::CloneOnRefPtr, "a: Rc<u8>, b: Box<Rc<u8>>", body);
        assert_eq!(body("(&a).clone();"), [1]);
        assert_eq!(body("let c = Rc::new(1); c.clone();"), [21]);
        assert_eq!(body("let c = Rc::downgrade(&a); c.clone();"), [28]);
        assert_eq!(body("println!(\"{}\", a.clone());"), [16]);
        assert_eq!(body("Rc::clone(&a); a.clone(1); b.clone();"), [0; 0]);
        // What is cloned is the `Arc`, not the guard that it is read through.
        let guarded =
            "use std::sync::{Arc, Mutex};\nfn f(m: &Mutex<Arc<u8>>) { let g = m.lock().unwrap(); let r = Arc::clone(&g); r.clone(); }";
        assert_eq!(places(Lint::CloneOnRefPtr, guarded).len(), 1);
        assert_eq!(places(Lint::CloneOnRefPtr, "struct Rc<T>(T);\nfn f(a: Rc<u8>) { a.clone(); }"), []);
        let text = "fn f(a: std::rc::Rc<u8>) { a.clone(); }";
        assert_eq!(found(Lint::CloneOnRefPtr, text), [(1, 28, "using `.clone()` on a ref-counted pointer".to_string())]);
    }

    #[test]
    fn a_slice_of_all_that_a_deref_gives_is_found() {
        let of = |ty: &str, value: &str| columns(Lint::DerefBySlicing, &format!("a: {ty}"), &format!("{value};")).len();
        for ty in ["Vec<u8>", "&Vec<u8>", "String", "Box<[u8]>", "Rc<str>", "&&str", "&mut [u8]"] {
            assert_eq!(of(ty, "&a[..]"), 1, "{ty}");
        }
        for ty in ["&[u8]", "&str", "[u8; 2]", "&[u8; 2]", "Box<Vec<u8>>", "Rc<String>", "Other", "VecDeque<u8>"] {
            assert_eq!(of(ty, "&a[..]"), 0, "{ty}");
        }
        for (value, count) in [
            ("&mut a[..]", 1),
            ("&mut &a[..]", 1),
            ("(&a[..]).read(b)", 1),
            ("(&a[..]).len()", 0),
            ("a[..].len()", 0),
            ("&a[..1]", 0),
            ("&a[1..]", 0),
            ("&a[1]", 0),
        ] {
            assert_eq!(of("&[u8]", value), count, "{value}");
        }
        assert_eq!(columns(Lint::DerefBySlicing, "a: String", "println!(\"{}\", &a[..]);"), [16]);
        let text = "fn f(a: String) { &a[..]; }";
        assert_eq!(found(Lint::DerefBySlicing, text), [(1, 19, "slicing when dereferencing would work".to_string())]);
    }

    #[test]
    fn an_unwrap_of_a_get_says_what_it_is_on() {
        let of = |ty: &str, name: &str| {
            let text = format!("{USES}\nfn f(a: {ty}) {{ a.{name}(0).unwrap(); }}");
            let name = format!("called `.{name}().unwrap()` on a ");
            found(Lint::GetUnwrap, &text).into_iter().map(|(.., m)| m.trim_start_matches(&name).to_string()).collect::<Vec<_>>()
        };
        for (ty, get, get_mut) in [
            ("&[u8]", &["slice"][..], &["slice"][..]),
            ("&Vec<u8>", &["slice"], &["slice"]),
            ("&[u8; 2]", &["slice"], &["slice"]),
            ("Box<[u8]>", &["slice"], &["slice"]),
            ("Vec<u8>", &["Vec"], &["Vec"]),
            ("VecDeque<u8>", &["VecDeque"], &["VecDeque"]),
            ("HashMap<u8, u8>", &["HashMap"], &[]),
            ("BTreeMap<u8, u8>", &["BTreeMap"], &[]),
            ("&HashMap<u8, u8>", &[], &[]),
            ("&VecDeque<u8>", &[], &[]),
            ("[u8; 2]", &[], &[]),
            ("&str", &[], &[]),
            ("Rc<[u8]>", &[], &[]),
            ("Other", &[], &[]),
        ] {
            assert_eq!(of(ty, "get"), get, "{ty}");
            assert_eq!(of(ty, "get_mut"), get_mut, "{ty}");
        }
        let at = |body: &str| columns(Lint::GetUnwrap, "a: Vec<u8>", body);
        assert_eq!(at("b(*a.get(0).unwrap());"), [3]);
        assert_eq!(at("b(*(a.get(0).unwrap()));"), [3]);
        assert_eq!(at("b(-a.get(0).unwrap());"), [4]);
        assert_eq!(at("a.get(0).expect(\"\"); a.get(0).copied().unwrap(); a.get().unwrap();"), [0; 0]);
        let text = "struct S(Vec<u8>);\nimpl S { fn a(&self) -> &Vec<u8> { &self.0 }\nfn b(&self) { self.a().get(0).unwrap(); self.0.get(0).unwrap(); } }";
        assert_eq!(places(Lint::GetUnwrap, text), [(3, 41)]);
    }

    #[test]
    fn what_is_forgotten_with_something_to_drop_is_found() {
        let of = |ty: &str| {
            let types = "struct No(u8);\nstruct Yes;\nimpl Drop for Yes { fn drop(&mut self) {} }\nstruct Has { a: u8, b: Yes }\nenum One { A(No), B(Has) }\nstruct Of<T>(T);\nunion U { a: u8 }";
            let text = format!("{USES}\n{types}\nfn f<T, C: Copy, D: Other, S: Send + 'static>(a: {ty}) {{ mem::forget(a); }}");
            let said = |m: String| m.trim_start_matches("usage of `mem::forget` on ").to_string();
            found(Lint::MemForget, &text).into_iter().map(|(.., m)| said(m)).collect::<Vec<_>>()
        };
        for ty in ["Vec<u8>", "Box<u8>", "Rc<u8>", "VecDeque<u8>", "BTreeMap<u8, u8>", "Yes", "Old<u8>"] {
            assert_eq!(of(ty), ["`Drop` type"], "{ty}");
        }
        for ty in ["String", "HashMap<u8, u8>", "Has", "One", "Option<String>", "[Yes; 2]", "T", "S", "Option<T>", "std::fs::File"] {
            assert_eq!(of(ty), ["type with `Drop` fields"], "{ty}");
        }
        for ty in ["u8", "No", "&String", "C", "Option<u8>", "[Yes; 0]", "D", "Of<u8>", "Of<String>", "U", "Other"] {
            assert_eq!(of(ty), [""; 0], "{ty}");
        }
        assert_eq!(places(Lint::MemForget, "use std::mem::forget as g;\nfn f() { g(String::new()); forget(String::new()); }"), [(2, 10)]);
        // The `where` of a method may be on a parameter of its `impl`.
        let of_impl = |bound: &str| {
            places(Lint::MemForget, &format!("struct S<T>(T);\nimpl<T> S<T> {{ fn f(a: T) where T: {bound} {{ std::mem::forget(a); }} }}"))
        };
        assert_eq!(of_impl("Copy"), []);
        assert_eq!(of_impl("Send").len(), 1);
        // The `T` of another item is not the one around the call.
        let of_others = |body: &str| {
            let items = "struct Slot<T> { value: Option<T> }\nstruct Two<T>([T; 2]);\nstruct W<T> { value: T, all: Vec<T> }\nfn id<T>(a: T) -> T { a }\nfn some<T>(a: T) -> Option<T> { Some(a) }";
            places(
                Lint::MemForget,
                &format!("{items}\nfn f<T>(t: T, a: Slot<u8>, b: W<u8>, c: Two<u8>, d: W<Slot<u8>>) {{ std::mem::forget({body}); }}"),
            )
            .len()
        };
        for body in ["a", "a.value", "b.value", "c", "c.0", "d.value", "id(1_u8)", "some(1_u8)"] {
            assert_eq!(of_others(body), 0, "{body}");
        }
        for body in ["t", "Some(t)", "b", "b.all"] {
            assert_eq!(of_others(body), 1, "{body}");
        }
        assert_eq!(places(Lint::MemForget, "fn forget(a: String) {}\nfn f() { forget(String::new()); }"), []);
    }

    #[test]
    fn a_rest_of_nothing_is_found() {
        let count =
            |item: &str, pattern: &str| places(Lint::RestPatInFullyBoundStructs, &format!("{item}\nfn f() {{ let {pattern} = a; }}")).len();
        for (item, pattern, want) in [
            ("struct S { a: u8, b: u8 }", "S { a, b, .. }", 1),
            ("struct S { a: u8, b: u8 }", "S { a, b }", 0),
            ("struct S { a: u8, b: u8 }", "S { a, .. }", 0),
            ("struct S { a: u8, b: u8 }", "Some(S { a: 1, b: _, .. })", 1),
            ("struct S<T: Clone>(T);", "S { 0: a, .. }", 1),
            ("struct S;", "S { .. }", 1),
            ("struct S { a: u8 } type A = S;", "A { a, .. }", 1),
            ("#[non_exhaustive] struct S { a: u8 }", "S { a, .. }", 0),
            ("struct S { a: u8, #[cfg(b)] b: u8 }", "S { a, .. }", 0),
            ("enum S { A { a: u8 } }", "S::A { a, .. }", 0),
            ("use b::S;", "S { a, .. }", 0),
        ] {
            assert_eq!(count(item, pattern), want, "{item} {pattern}");
        }
        assert_eq!(
            places(Lint::RestPatInFullyBoundStructs, "struct S { a: u8 }\nimpl S { fn f(&self) { let Self { a, .. } = self; } }"),
            []
        );
        let message = "unnecessary use of `..` pattern in struct binding. All fields were already bound".to_string();
        assert_eq!(found(Lint::RestPatInFullyBoundStructs, "struct S;\nfn f(S { .. }: S) {}"), [(2, 6, message)]);
    }

    #[test]
    fn a_text_that_is_made_a_string_by_its_display_is_found() {
        let of = |value: &str| columns(Lint::StrToString, "a: &str, b: String, c: Option<&str>, d: &[&str]", &format!("{value};"));
        for (value, want) in [
            ("\"a\".to_string()", vec![1]),
            ("(a).to_string()", vec![1]),
            ("b.trim().to_string()", vec![1]),
            ("(&b[1..]).to_string()", vec![1]),
            ("concat!(\"a\").to_string()", vec![1]),
            ("c.unwrap().to_string()", vec![1]),
            ("c.map(|c| c.to_string())", vec![11]),
            ("c.map(ToString::to_string)", vec![7]),
            ("a.lines().map(|l| l.to_string())", vec![19]),
            ("a.lines().map(|l| { l.to_string() })", vec![21]),
            ("a.split(',').rev().map(ToString::to_string)", vec![24]),
            ("g(str::to_string)", vec![3]),
            ("println!(\"{}\", a.to_string())", vec![16]),
            ("b.to_string()", vec![]),
            ("b[1..].to_string()", vec![]),
            ("(&a).to_string()", vec![]),
            ("a.to_owned()", vec![]),
            ("str::to_string(a)", vec![]),
            ("let g = str::to_string", vec![]),
            ("d.iter().map(|d| d.to_string())", vec![]),
            ("d.iter().map(ToString::to_string)", vec![]),
            ("a.chars().map(|c| c.to_string())", vec![]),
            ("a.lines().map(|l| { let l = g(l); l.to_string() })", vec![]),
            ("a.lines().fold(b, |l, m| l.to_string())", vec![]),
            ("g(ToString::to_string)", vec![]),
        ] {
            assert_eq!(of(value), want, "{value}");
        }
        let message = "`ToString::to_string` used as `&str` to `String` converter".to_string();
        assert_eq!(found(Lint::StrToString, "fn f() { g(str::to_string); }"), [(1, 12, message)]);
        assert_eq!(found(Lint::StrToString, "fn f() { \"\".to_string(); }"), [(1, 10, "`to_string()` called on a `&str`".to_string())]);
    }

    #[test]
    fn a_sum_with_a_string_is_found() {
        let of = |value: &str| columns(Lint::StringAdd, "a: String, b: &str, c: u8", &format!("let d = {value};"));
        for (value, want) in [
            ("a + b", vec![9]),
            ("a + b + b", vec![9, 9]),
            ("(a) + b", vec![9]),
            ("format!(\"a\") + b", vec![9]),
            ("String::new() + b", vec![9]),
            ("c.to_string() + b", vec![9]),
            ("b.to_owned() + b", vec![9]),
            ("g(a + b)", vec![11]),
            ("c + 1", vec![]),
            ("b + b", vec![]),
            ("g() + b", vec![]),
            ("a - b", vec![]),
        ] {
            assert_eq!(of(value), want, "{value}");
        }
        let message = "you added something to a string. Consider using `String::push_str()` instead".to_string();
        assert_eq!(found(Lint::StringAdd, "fn f(a: String) { a + \"b\"; }"), [(1, 19, message)]);
    }

    #[test]
    fn a_sum_that_is_assigned_to_its_first_part_is_found() {
        let of = |statement: &str| columns(Lint::StringAddAssign, "mut a: String, b: String, mut c: u8, mut s: Vec<String>", statement);
        for (statement, want) in [
            ("a = a + \"b\";", 1),
            ("a = (a + \"b\");", 1),
            ("(a) = (a) + \"b\";", 1),
            ("s[0] = s[0] + \"b\";", 1),
            ("a = b + \"b\";", 0),
            ("a = a + \"b\" + \"c\";", 0),
            ("a += \"b\";", 0),
            ("c = c + 1;", 0),
            ("s[0] = s[1] + \"b\";", 0),
        ] {
            assert_eq!(of(statement).len(), want, "{statement}");
        }
        let message = "you assigned the result of adding something to this string. Consider using `String::push_str()` instead".to_string();
        assert_eq!(found(Lint::StringAddAssign, "fn f(mut a: String) { a = a + \"b\"; }"), [(1, 23, message)]);
        // One of the two is reported.
        let both = |on: &str| {
            let text = format!("#![warn({on})]\nfn f(mut a: String) {{ a = a + \"b\"; }}");
            let lints = crate::lint_source(&text, &crate::Config::default()).into_iter().map(|f| f.lint);
            lints.filter(|l| super::LINTS.contains(l)).collect::<Vec<_>>()
        };
        assert_eq!(both("clippy::string_add"), [Lint::StringAdd]);
        assert_eq!(both("clippy::string_add, clippy::string_add_assign"), [Lint::StringAddAssign]);
        // By the level at the sum, whatever another place has.
        let at_the_sum = "clippy::string_add, clippy::string_add_assign)]\n#![allow(clippy::string_add_assign";
        assert_eq!(both(at_the_sum), [Lint::StringAdd]);
    }

    #[test]
    fn a_while_that_compares_floats_is_found() {
        let of = |condition: &str| columns(Lint::WhileFloat, "a: f32, b: u8, c: Option<f32>, d: &f64", &format!("while {condition} {{}}"));
        for (condition, want) in [
            ("a < 1.0", vec![7]),
            ("(a < 1.0)", vec![7]),
            ("1f32 != a", vec![7]),
            ("a * 2.0 < a.sqrt()", vec![7]),
            ("b as f64 <= 1.0", vec![7]),
            ("a < f32::MAX", vec![7]),
            ("a < std::f32::consts::PI", vec![7]),
            ("g() < 1.0", vec![7]),
            ("b < 1", vec![]),
            ("a < 1.0 && b < 1", vec![]),
            ("!(a < 1.0)", vec![]),
            ("c == Some(1.0)", vec![]),
            ("d < &1.0", vec![]),
            ("a.is_nan()", vec![]),
            ("let Some(1.0) = c", vec![]),
        ] {
            assert_eq!(of(condition), want, "{condition}");
        }
        assert_eq!(columns(Lint::WhileFloat, "a: f32", "if a < 1.0 {}"), [0; 0]);
        // A function of the name hides no type.
        assert_eq!(places(Lint::WhileFloat, "fn f32() {}\nfn f(a: f32) { while a < 1.0 {} }"), [(2, 22)]);
        assert_eq!(places(Lint::WhileFloat, "struct f32;\nfn f(a: f32) { while a < 1.0 {} }"), []);
        let text = "fn f(a: f32) { while a < 1.0 {} }";
        assert_eq!(found(Lint::WhileFloat, text), [(1, 22, "while condition comparing floats".to_string())]);
    }

    #[test]
    fn they_are_off_until_something_turns_them_on() {
        for (lint, group, text) in [
            (Lint::GetUnwrap, "restriction", "fn f(a: &[u8]) { a.get(0).unwrap(); }"),
            (Lint::StringAddAssign, "pedantic", "fn f(mut a: String) { a = a + \"b\"; }"),
            (Lint::WhileFloat, "nursery", "fn f(a: f32) { while a < 1.0 {} }"),
        ] {
            let count = |text: &str| crate::lint_source(text, &crate::Config::default()).iter().filter(|f| f.lint == lint).count();
            assert_eq!(count(text), 0);
            assert_eq!(count(&format!("#![warn(clippy::{group})]\n{text}")), 1);
        }
    }
}
