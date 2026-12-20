//! rust-analyzer's diagnostics as rustc's codes, with the codes `ra_ap_ide_diagnostics` 0.0.372 gives them (one
//! differs: a field that isn't there is E0609 or E0610 in rustc, not E0559).

use ra_ap_hir::{
    self as hir, AnyDiagnostic as D, AssocItem, CastError, HasSource, HirDisplay, InFile, InvalidPatPathResKind, Semantics, UnsafeLint,
    VariantId,
};
use ra_ap_hir_def::expr_store::ExprOrPatPtr;
use ra_ap_ide_db::{FileRange as At, RootDatabase};
use ra_ap_syntax::{AstNode, AstPtr, SyntaxNode, SyntaxNodePtr, TextRange, ast};

pub enum Outcome {
    Error {
        code: &'static str,
        at: At,
        message: String,
    },
    /// rust-analyzer met something it can't follow, so an error there would not be seen.
    NotChecked {
        kind: &'static str,
        at: At,
        reason: String,
    },
    /// Code `cfg` turns off.
    Inactive(At),
    /// A lint or a style hint, not a compile error.
    Lint,
}

struct Cx<'a, 'db> {
    sema: &'a Semantics<'db, RootDatabase>,
}

impl Cx<'_, '_> {
    fn at<N: AstNode>(&self, node: InFile<AstPtr<N>>) -> At {
        self.node(node.map(|p| p.syntax_node_ptr()))
    }

    fn node(&self, node: InFile<SyntaxNodePtr>) -> At {
        self.sema.diagnostics_display_range(node)
    }

    fn range(&self, range: InFile<TextRange>) -> At {
        self.sema.diagnostics_display_range_for_range(range)
    }

    /// The method's or field's name in `a.b` and `a.b()`: where rustc points, and often another line than `a`.
    fn name(&self, expr: InFile<ExprOrPatPtr>) -> At {
        let tree: SyntaxNode = self.sema.parse_or_expand(expr.file_id);
        let node = expr.value.syntax_node_ptr().to_node(&tree);
        let name = ast::MethodCallExpr::cast(node.clone())
            .and_then(|c| c.name_ref())
            .or_else(|| ast::FieldExpr::cast(node.clone()).and_then(|f| f.name_ref()));
        match name {
            Some(name) => self.range(expr.with_value(name.syntax().text_range())),
            None => self.at(expr),
        }
    }
}

pub fn describe<'db>(sema: &Semantics<'db, RootDatabase>, krate: hir::Crate, diagnostic: &D<'db>) -> Outcome {
    let db = sema.db;
    let target = krate.to_display_target(db);
    let cx = Cx { sema };
    let error = |code, at, message: &str| Outcome::Error { code, at, message: message.to_owned() };
    let not_checked = |kind, at, reason: String| Outcome::NotChecked { kind, at, reason };
    let show = |ty: &hir::Type<'db>| ty.display(db, target).to_string();
    match diagnostic {
        // What it can't follow.
        D::MacroError(d) => not_checked("macro", cx.range(d.range), d.message.clone()),
        D::MacroDefError(d) => not_checked("macro", cx.node(d.node.map(|n| n.syntax_node_ptr())), d.message.clone()),
        D::MacroExpansionParseError(d) => {
            let errors: Vec<String> = d.errors.iter().take(4).map(ToString::to_string).collect();
            not_checked("macro", cx.range(d.range), format!("the expansion does not parse: {}", errors.join("; ")))
        }
        D::UnimplementedBuiltinMacro(d) => not_checked("macro", cx.node(d.node), "a built-in macro rust-analyzer does not know".to_owned()),
        D::TypeMismatch(d) if d.expected.is_unknown() || d.actual.is_unknown() => {
            not_checked("unknown-type", cx.at(d.expr_or_pat), "one side of the expected type is unknown".to_owned())
        }

        D::InactiveCode(d) => Outcome::Inactive(cx.node(d.node)),

        // Lints and hints.
        D::IncorrectCase(_)
        | D::RemoveTrailingReturn(_)
        | D::RemoveUnnecessaryElse(_)
        | D::ReplaceFilterMapNextWithFindMap(_)
        | D::UnusedMustUse(_) => Outcome::Lint,
        D::ElidedLifetimesInPath(d) if !d.hard_error => Outcome::Lint,
        D::MissingUnsafe(d) if !matches!(d.lint, UnsafeLint::HardError) => Outcome::Lint,

        // Names.
        D::UnresolvedIdent(d) => {
            let (node, range) = d.node.value;
            let mut at = cx.at(d.node.with_value(node));
            if let Some(range) = range {
                at.range = range + at.range.start(); // a name in a format string
            }
            error("E0425", at, "no such value in this scope")
        }
        D::UnresolvedImport(d) => error("E0432", cx.at(d.decl), "unresolved import"),
        D::UnresolvedExternCrate(d) => error("E0463", cx.at(d.decl), "unresolved extern crate"),
        D::UnresolvedModule(d) => error("E0583", cx.at(d.decl), "no file for this module"),
        D::UnresolvedMacroCall(d) => {
            let name = d.path.display(db, ra_ap_syntax::Edition::CURRENT).to_string();
            error("macro", cx.range(d.range), &format!("cannot find macro `{name}`"))
        }
        // After another error the receiver's type falls back to `!`.
        D::UnresolvedMethodCall(d) if d.receiver.is_never() => {
            let reason = format!("the receiver of `{}` has no known type", d.name.as_str());
            Outcome::NotChecked { kind: "unknown-type", at: cx.name(d.expr), reason }
        }
        D::UnresolvedMethodCall(d) => {
            let message = format!("no method `{}` on `{}`", d.name.as_str(), show(&d.receiver));
            error("E0599", cx.name(d.expr), &message)
        }
        D::UnresolvedField(d) => {
            let code = if d.method_with_same_name_exists { "E0615" } else { "E0609" };
            let message = format!("no field `{}` on `{}`", d.name.as_str(), show(&d.receiver));
            error(code, cx.name(d.expr), &message)
        }
        D::UnresolvedAssocItem(d) => error("E0599", cx.at(d.expr_or_pat), "no such associated item"),
        D::UnresolvedAssociatedType(d) => error("E0220", cx.at(d.segment), "no such associated type"),
        D::UndeclaredLabel(d) => error("E0426", cx.at(d.node), "undeclared label"),
        D::UnreachableLabel(d) => error("E0767", cx.at(d.node), "unreachable label"),
        D::NoSuchField(d) => {
            let code = match d.variant {
                _ if d.private.is_some() => "E0451",
                VariantId::EnumVariantId(_) => "E0559",
                _ => "E0560",
            };
            error(code, cx.at(d.field), "no such field, or a private one")
        }

        // Types.
        D::TypeMismatch(d) => {
            let message = format!("expected {}, found {}", show(&d.expected), show(&d.actual));
            error("E0308", cx.at(d.expr_or_pat), &message)
        }
        D::UnimplementedTrait(d) => {
            let at = cx.node(d.span.map(|p| p.syntax_node_ptr()));
            error("E0277", at, &format!("`{}` is not satisfied", d.trait_predicate.display(db, target)))
        }
        D::MethodCallIllegalSizedBound(d) => error("E0277", cx.at(d.call_expr), "the size is not known"),
        D::TypeMustBeKnown(d) => error("E0282", cx.node(d.at_point.map(|p| p.syntax_node_ptr())), "type annotations needed"),
        D::MismatchedArgCount(d) => {
            let code = if d.is_fn_trait_call { "E0057" } else { "E0061" };
            error(code, cx.name(d.call_expr), &format!("expected {} arguments, found {}", d.expected, d.found))
        }
        D::MismatchedTupleStructPatArgCount(d) => {
            error("E0023", cx.at(d.expr_or_pat), &format!("expected {} fields, found {}", d.expected, d.found))
        }
        D::MismatchedArrayPatLen(d) => error(if d.has_rest { "E0528" } else { "E0527" }, cx.at(d.pat), "wrong array pattern length"),
        D::ArrayPatternWithoutFixedLength(d) => error("E0730", cx.at(d.pat), "array of unknown length"),
        D::ExpectedArrayOrSlicePat(d) => error("E0529", cx.at(d.pat), "expected an array or a slice"),
        D::ExpectedFunction(d) => error("E0618", cx.at(d.call), "expected a function"),
        D::CannotBeDereferenced(d) => error("E0614", cx.at(d.expr), "cannot be dereferenced"),
        D::UnaryOperatorCannotBeApplied(d) => error("E0600", cx.at(d.expr), "the operator does not apply"),
        D::CannotImplicitlyDerefTraitObject(d) => error("E0033", cx.at(d.pat), "cannot dereference a trait object"),
        D::CannotIndexInto(d) => error("E0608", cx.at(d.expr), "cannot be indexed"),
        D::CastToUnsized(d) => error("E0620", cx.at(d.expr), "cast to an unsized type"),
        D::InvalidCast(d) => error(cast_code(&d.error), cx.at(d.expr), "invalid cast"),
        D::FunctionalRecordUpdateOnNonStruct(d) => error("E0436", cx.at(d.base_expr), "not a struct"),
        D::MissingFields(d) => {
            let names: Vec<&str> = d.missed_fields.iter().map(|(n, _)| n.as_str()).collect();
            let at = match &d.field_list_parent_path {
                Some(path) => cx.at(InFile::new(d.file, *path)),
                None => cx.at(InFile::new(d.file, d.field_list_parent)),
            };
            // A pattern without `..` is E0027, a struct expression E0063.
            let tree = sema.parse_or_expand(d.file);
            let pattern = ast::RecordPat::can_cast(d.field_list_parent.syntax_node_ptr().to_node(&tree).kind());
            error(if pattern { "E0027" } else { "E0063" }, at, &format!("missing {}", names.join(", ")))
        }
        D::DuplicateField(d) => error("E0062", cx.at(d.field), "field given twice"),
        D::MissingMatchArms(d) => error("E0004", cx.at(d.scrutinee_expr), &d.uncovered_patterns),
        D::NonExhaustiveLet(d) => error("E0005", cx.at(d.pat), &d.uncovered_patterns),
        D::NonExhaustiveRecordExpr(d) => error("E0639", cx.at(d.expr), "a non-exhaustive struct"),
        D::NonExhaustiveRecordPat(d) => error("E0638", cx.at(d.pat), "a non-exhaustive struct"),
        D::InvalidRangePatType(d) => error("E0029", cx.at(d.pat), "a range of something that has no order"),
        D::InvalidPatPathRes(d) => {
            let generic = matches!(d.kind, InvalidPatPathResKind::GenericParam | InvalidPatPathResKind::ImplSelf);
            error(if generic { "E0158" } else { "E0532" }, cx.at(d.pat), "not a pattern")
        }
        D::InvalidLhsOfAssignment(d) => error("E0070", cx.at(d.lhs), "cannot be assigned to"),
        D::MutRefInImmRefPat(d) => error("E0596", cx.at(d.pat), "`ref mut` behind a shared reference"),
        D::MutableRefBinding(d) => error("E0658", cx.at(d.pat), "`mut ref`"),
        D::MatchInheritedImmRefWithMutRefPat(d) => error("E0308", cx.at(d.pat), "`&mut` pattern behind `&`"),
        D::TypedHole(d) => error("E0282", cx.at(d.expr), "`_` in an expression"),
        D::ExplicitDropMethodUse(d) => {
            let at = d.expr_or_path.either(|call| cx.at(call), |path| cx.at(path));
            error("E0040", at, "`Drop::drop` called")
        }

        // Generics.
        D::GenericArgsProhibited(d) => error("E0109", cx.at(d.args), "generic arguments not allowed"),
        D::ParenthesizedGenericArgsWithoutFnTrait(d) => error("E0214", cx.at(d.args), "parenthesized arguments"),
        D::BadRtn(d) => error("syntax", cx.at(d.rtn), "return type notation"),
        D::InferVarsNotAllowed(d) => error("E0121", cx.node(d.node), "`_` in a signature"),
        D::IncorrectGenericsLen(d) => {
            error("E0107", cx.at(d.generics_or_segment), &format!("expected {}, found {}", d.expected, d.provided))
        }
        D::IncorrectGenericsOrder(d) => error("E0747", cx.at(d.provided_arg), "generic arguments out of order"),
        D::MissingLifetime(d) => error("E0106", cx.at(d.generics_or_segment), "missing lifetime"),
        D::ElidedLifetimesInPath(d) => error("E0726", cx.at(d.generics_or_segment), "hidden lifetime"),
        D::GenericDefaultRefersToSelf(d) => error("E0735", cx.at(d.segment), "`Self` in a default"),

        // Privacy and unsafety.
        D::PrivateAssocItem(d) => error("E0624", cx.name(d.expr_or_pat), "a private item"),
        D::PrivateField(d) => error("E0616", cx.name(d.expr), "a private field"),
        D::MissingUnsafe(d) => error("E0133", cx.at(d.node), "needs `unsafe`"),

        // Impls.
        D::IncoherentImpl(d) => error("E0116", cx.at(InFile::new(d.file_id, d.impl_)), "impl of a foreign type"),
        D::TraitImplOrphan(d) => error("E0117", cx.at(InFile::new(d.file_id, d.impl_)), "impl of a foreign trait"),
        D::TraitImplIncorrectSafety(d) => {
            let code = if d.should_be_safe { "E0199" } else { "E0200" };
            error(code, cx.at(InFile::new(d.file_id, d.impl_)), "`unsafe` is wrong on this impl")
        }
        D::TraitImplMissingAssocItems(d) => {
            let names: Vec<&str> = d.missing.iter().map(|(n, _)| n.as_str()).collect();
            error("E0046", cx.at(InFile::new(d.file_id, d.impl_)), &format!("missing {}", names.join(", ")))
        }
        D::TraitImplRedundantAssocItems(d) => {
            let (name, item) = &d.assoc_item;
            let (code, at) = match item {
                AssocItem::Function(f) => ("E0407", f.source(db).map(|s| cx.node(s.map(|n| SyntaxNodePtr::new(n.syntax()))))),
                AssocItem::Const(c) => ("E0438", c.source(db).map(|s| cx.node(s.map(|n| SyntaxNodePtr::new(n.syntax()))))),
                AssocItem::TypeAlias(t) => ("E0437", t.source(db).map(|s| cx.node(s.map(|n| SyntaxNodePtr::new(n.syntax()))))),
            };
            let at = at.unwrap_or_else(|| cx.at(InFile::new(d.file_id, d.impl_)));
            error(code, at, &format!("`{}` is not in the trait", name.as_str()))
        }

        // Where an expression may stand.
        D::AwaitOutsideOfAsync(d) => error("E0728", cx.at(d.node), "`.await` outside `async`"),
        D::BreakOutsideOfLoop(d) => error(if d.bad_value_break { "E0571" } else { "E0268" }, cx.at(d.expr), "`break` or `continue` here"),
        D::YieldOutsideCoroutine(d) => error("E0627", cx.at(d.expr), "`yield` outside a coroutine"),
        D::ReturnOutsideFunction(d) => error("E0572", cx.at(d.expr), "`return` outside a function"),
        D::FruInDestructuringAssignment(d) => error("E0797", cx.at(d.node), "`..base` in an assignment"),
        D::MissingBody(d) => error("syntax", cx.node(d.node), "no body"),
        D::PatternArgInExternFn(d) => error("E0130", cx.at(d.node), "a pattern in a foreign function"),
        D::UnionExprMustHaveExactlyOneField(d) => error("E0784", cx.at(d.expr), "a union has one field"),
        D::UnionPatMustHaveExactlyOneField(d) => error("E0784", cx.at(d.pat), "a union has one field"),
        D::UnionPatHasRest(d) => error("E0784", cx.at(d.pat), "`..` in a union pattern"),
        D::InvalidDeriveTarget(d) => error("E0774", cx.range(d.range), "`derive` on something else"),
        D::MalformedDerive(d) => error("E0777", cx.range(d.range), "a malformed `derive`"),
    }
}

fn cast_code(error: &CastError) -> &'static str {
    match error {
        CastError::CastToBool => "E0054",
        CastError::CastToChar => "E0604",
        CastError::SizedUnsizedCast => "E0607",
        CastError::NonScalar => "E0605",
        CastError::PtrPtrAddingAutoTraits => "E0804",
        CastError::Unknown
        | CastError::DifferingKinds
        | CastError::IllegalCast
        | CastError::IntToWideCast
        | CastError::NeedDeref
        | CastError::NeedViaPtr
        | CastError::NeedViaThinPtr
        | CastError::NeedViaInt => "E0606",
    }
}
