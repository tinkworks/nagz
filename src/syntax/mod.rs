//! The lints of clippy's early passes: they need a node and what is written around it, no names and no types.
//!
//! The tree is walked once for all of them ([`walk`]), and [`lint`] gives each node to the families that say they are for its
//! kind ([`FAMILIES`]). Each family is in its own file and is ported from the file of the same lint in clippy's source
//! (1.100.1). clippy's early passes see code after macros are expanded. This sees what is written, and of macros the
//! arguments of std's ([`arguments`]).

pub(crate) mod absolute_paths;
pub(crate) mod arguments;
pub(crate) mod arithmetic;
pub(crate) mod around_calls;
pub(crate) mod asm;
pub(crate) mod assertions;
pub(crate) mod attributes;
mod binders;
mod bindings;
mod bit_masks;
pub(crate) mod blocks;
mod borrows;
pub(crate) mod bounds;
pub(crate) mod branches;
pub(crate) mod calls;
pub(crate) mod cases;
pub(crate) mod cognitive;
pub(crate) mod constructs;
pub(crate) mod declarations;
mod definitions;
pub(crate) mod doc_breaks;
pub(crate) mod doc_markdown;
mod docs;
mod empty_lines;
pub(crate) mod eq_derives;
mod expressions;
pub(crate) mod float_consts;
pub(crate) mod flops;
pub(crate) mod flow;
mod formatting;
pub(crate) mod groupings;
pub(crate) mod handling;
mod idioms;
pub(crate) mod impls;
pub(crate) mod imports;
mod invisible;
pub(crate) mod item_lints;
mod items;
pub(crate) mod layouts;
pub(crate) mod leftovers;
pub(crate) mod lifetimes;
mod literals;
pub(crate) mod locals;
mod macro_calls;
pub(crate) mod mixed_reads;
pub(crate) mod naming;
pub(crate) mod non_expressive_names;
pub(crate) mod numbers;
pub(crate) mod options;
pub(crate) mod ordering;
pub(crate) mod panics;
mod patterns;
mod pedantic_attrs;
pub(crate) mod placeholders;
pub(crate) mod pointers;
pub(crate) mod provided_methods;
pub(crate) mod pushes;
pub(crate) mod raw_strings;
pub(crate) mod regexes;
pub(crate) mod rest_patterns;
pub(crate) mod restrictions;
pub(crate) mod result_states;
pub(crate) mod safe_comments;
pub(crate) mod same_names;
pub(crate) mod scan;
pub(crate) mod scope;
pub(crate) use scope::{Name, resolve, segments};
pub(crate) use std_items::{Std, which};
pub(crate) mod self_names;
pub(crate) mod shadowing;
pub(crate) mod shadows;
pub(crate) mod shortcuts;
pub(crate) mod single_imports;
pub(crate) mod slice_asserts;
pub(crate) mod std_crates;
mod std_items;
pub(crate) mod std_values;
pub(crate) mod tails;
pub(crate) mod test_module;
mod trait_impls;
pub(crate) mod trait_names;
pub(crate) mod tuple_arrays;
pub(crate) mod typed;
mod underscores;
pub(crate) mod unexpected_cfgs;
mod unicode;
pub(crate) mod uninhabited;
pub(crate) mod unused;
pub(crate) mod unused_attributes;
pub(crate) mod usages;
pub(crate) mod uses;
pub(crate) mod values;
pub(crate) mod walk;
pub(crate) mod wild_enums;

use crate::preview::LintSet;
use crate::tokens::Scope;
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::{NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::LazyLock;

/// What the types say in the same words.
#[cfg(feature = "types")]
pub(crate) use arguments::printed;
/// What the lints of [`idioms`] get wrong, which [`Lint::gap`] says.
pub(crate) use attributes::levels_of_file;
pub(crate) use doc_markdown::is_rewritten;
pub(crate) use docs::{Footnote, Footnotes, exported as exported_docs, footnotes, gap as docs_gap, may_panic};
pub(crate) use empty_lines::{Gap, gaps, leaves_the_code, stays};
pub(crate) use flow::{last_reserve, peel_blocks, peel_blocks_with_stmt, repeated_operand};
#[cfg(feature = "types")]
pub(crate) use idioms::{
    C_STR_LITERALS, CMP_NULL, CONCAT, ENDS_WITH, FROM_BYTES, FROM_PTR, MANUALLY, MODULO_MINUS_ONE, MODULO_ONE, PARENS, STARTS_WITH,
    int_value, is_nul_terminated, is_parenthesized_bound, is_useless_as, is_zero_cast, known_constants, may_lose_parens, msrv_has,
    parenthesized, peel_parens, zero_to,
};
pub(crate) use idioms::{gap, is_null_call};
pub(crate) use literals::{grouped, in_one_case, in_other_bases, with_letter};
pub(crate) use macro_calls::usual as usual_brace;
pub(crate) use numbers::help_for_legacy_import;
#[cfg(feature = "types")]
pub(crate) use uses::{is_trait_of, say_disallowed};

/// What takes a finding: the lint, the node whose attributes set its level, where clippy points, and what it says.
type Sink<'a> = dyn FnMut(Lint, &SyntaxNode, TextSize, Cow<'static, str>) + 'a;

/// A [`Sink`] that is told too which build alone has the finding: the one with `cfg(test)`, or the one without it.
type BuildSink<'a> = dyn FnMut(Lint, &SyntaxNode, TextSize, Cow<'static, str>, Option<bool>) + 'a;

/// What a [`Sink`] takes.
type Said = (Lint, SyntaxNode, TextSize, Cow<'static, str>);

/// The one build that has the finding that is given to a [`Sink`], for a lint whose answer a `cfg` in the code changes. `None`, as it is for
/// nearly all: every build that has the code.
#[derive(Default)]
struct OneBuild(Cell<Option<bool>>);

impl OneBuild {
    /// Give `sink` what a lint says in the build here without `cfg(test)` and in the one with it: once, if that is the same.
    fn report(&self, [without, with]: [Option<Said>; 2], sink: &mut Sink<'_>) {
        if without == with {
            if let Some((lint, at, start, message)) = with {
                sink(lint, &at, start, message);
            }
            return;
        }
        for (test, said) in [(false, without), (true, with)] {
            let Some((lint, at, start, message)) = said else { continue };
            self.0.set(Some(test));
            sink(lint, &at, start, message);
            self.0.set(None);
        }
    }
}

/// The macro call that a tree of arguments is from, and where that call is.
#[derive(Clone, Copy)]
pub(crate) struct Place<'a> {
    call: &'a SyntaxNode,
    /// The call around that one, when it is in arguments too.
    outside: Option<&'a Place<'a>>,
    /// Which argument of the call is a format string.
    format: Option<usize>,
    /// How many calls are around that one.
    depth: usize,
}

impl Place<'_> {
    /// The call in the file that the others are in.
    fn outermost(&self) -> &SyntaxNode {
        std::iter::successors(Some(self), |p| p.outside).last().map_or(self.call, |p| p.call)
    }
}

/// The scope of a finding that one build alone has, as a [`BuildSink`] is told.
pub(crate) fn in_build(build: Option<bool>) -> Scope {
    under(build.map(|test| if test { "cfg(test)" } else { "cfg(not(test))" }))
}

/// The scope of a finding on an attribute that a `cfg_attr` gives in the builds with `cfg` alone, if it says one.
fn under(cfg: Option<&str>) -> Scope {
    // A `cfg(test)` here says that it is test code, as one above an item does.
    cfg.map_or_default(|cfg| Scope { attrs: Rc::new(vec![cfg.to_string()]), given: true, ..Scope::default() })
}

/// Run every lint of this module on `node` itself, and on what is in it when it is a call of one of std's macros.
pub(crate) fn lint(
    node: &SyntaxNode,
    config: &Config,
    own: &arguments::OwnMacros<'_>,
    report: &mut dyn FnMut(Lint, &SyntaxNode, TextSize, String, &Scope),
) {
    if matches!(node.kind(), SyntaxKind::ATTR | SyntaxKind::FN) {
        metered("pedantic_attributes", || {
            pedantic_attrs::conditional(node, config, &mut |lint, start, message, cfg| {
                report(lint, node, start, message, &under(cfg));
            });
        });
    }
    if attributes::wants(node.kind()) || walk::every_kind() {
        metered("attributes", || {
            attributes::check(node, config, own.is_within(), &mut |owner, (lint, start, message), cfg| {
                report(lint, owner, start, message.into_owned(), &under(cfg));
            });
        });
    }
    if matches!(node.kind(), SyntaxKind::ATTR | SyntaxKind::MACRO_CALL) && config.on.has(Lint::UnexpectedCfgs) {
        metered("unexpected_cfgs", || {
            unexpected_cfgs::check(node, config, own, &mut |at, start, message, under| {
                let of_what_loads = node.parent().as_ref() == Some(at) && at.kind() == SyntaxKind::SOURCE_FILE;
                let scope = Scope { attrs: Rc::new(under), of_what_loads, ..Scope::default() };
                report(Lint::UnexpectedCfgs, at, start, message.into_owned(), &scope);
            });
        });
    }
    if config.on.has(Lint::UnusedAttributes) && (unused_attributes::wants(node.kind()) || walk::every_kind()) {
        metered("unused_attributes", || {
            unused_attributes::check(node, config, &mut |at, start, message, cfg, of_call, of_crate| {
                let mut scope = Scope { of_crate, ..under(cfg) };
                if !of_call.is_empty() {
                    // What gives the attribute comes last.
                    scope.attrs = Rc::new(of_call.iter().chain(&*scope.attrs).cloned().collect());
                }
                report(Lint::UnusedAttributes, at, start, message.into_owned(), &scope);
            });
        });
    }
    if node.kind() != SyntaxKind::MACRO_CALL {
        check(node, config, own, None, &mut |lint, at, start, message, build| {
            let sure = lint == Lint::ItemsAfterTestModule && test_module::passes_over_a_module(at, config);
            report(lint, at, start, message.into_owned(), &Scope { sure, ..in_build(build) });
        });
        return;
    }
    let mut sink = |lint, at: &SyntaxNode, start, message: Cow<'static, str>| {
        report(lint, at, start, message.into_owned(), &Scope::default());
    };
    if let Some((name, tree)) = arguments::name_and_tree(node) {
        if name.text() == "dbg" {
            dbg_call(node, own, &mut sink);
        }
        if [Lint::InlineAsmX86AttSyntax, Lint::InlineAsmX86IntelSyntax].into_iter().any(|lint| config.on.has(lint)) {
            metered("inline_asm", || asm::check(node, &name, &tree, config, own, &mut sink));
        }
        metered("nonstandard_macro_braces", || macro_calls::braces(node, &name, &tree, config, &mut sink));
        arguments::check(node, &name, &tree, config, own, None, &mut |lint, start, message, above| {
            let Scope { attrs: of_build, given, .. } = in_build(above.build);
            let mut attrs = above.attrs;
            attrs.extend(of_build.iter().cloned());
            let scope = Scope { attrs: Rc::new(attrs), given, end: above.end, in_tests: above.in_tests, ..Scope::default() };
            report(lint, node, start, message.into_owned(), &scope);
        });
    }
}

/// Run the lints that read the text of a `dbg!`'s arguments on `call`, one by that name.
fn dbg_call(call: &SyntaxNode, own: &arguments::OwnMacros<'_>, sink: &mut Sink<'_>) {
    metered("invisible_characters", || invisible::dbg_call(call, own, sink));
    metered("unicode", || unicode::dbg_call(call, own, sink));
}

/// What a lint may ask of beside its node.
struct At<'a, 'o> {
    config: &'a Config,
    own: &'a arguments::OwnMacros<'o>,
    /// The macro call whose arguments the node is in.
    outside: Option<&'a Place<'a>>,
    one_build: OneBuild,
}

/// Lints that look at the same nodes.
struct Family {
    /// What the speed guard calls their work; none for a family that says it of each of its lints.
    meter: Option<&'static str>,
    kinds: Kinds,
    check: fn(&SyntaxNode, &At<'_, '_>, &mut Sink<'_>),
    /// Every lint that it may find: it isn't run where none of them is on. Without them it always is.
    lints: Option<LintSet>,
}

impl Family {
    /// This family with the lints that it may find, all of them: a test build panics when it finds another.
    const fn of(self, lints: &[Lint]) -> Family {
        Family { lints: Some(LintSet::of(lints)), ..self }
    }

    /// Whether one of its lints is on.
    fn is_on(&self, on: &LintSet) -> bool {
        self.lints.as_ref().is_none_or(|lints| lints.meets(on))
    }
}

/// The kinds of node that a family is run on.
enum Kinds {
    /// Those that its file declares beside its `check`, which finds nothing on any other: a test holds the two together.
    Declared(fn(SyntaxKind) -> bool),
    /// Those said here alone: `check` takes the kind for granted.
    Given(fn(SyntaxKind) -> bool),
}

impl Kinds {
    /// Is `kind` one of them? With `every`, a declared one is not asked.
    fn has(&self, kind: SyntaxKind, every: bool) -> bool {
        match self {
            Kinds::Declared(wants) => every || wants(kind),
            Kinds::Given(wants) => wants(kind),
        }
    }
}

/// A family whose file has `wants` and `check`.
const fn declared(meter: &'static str, wants: fn(SyntaxKind) -> bool, check: fn(&SyntaxNode, &At<'_, '_>, &mut Sink<'_>)) -> Family {
    Family { meter: Some(meter), kinds: Kinds::Declared(wants), check, lints: None }
}

/// A family that is run on the kinds that `wants` says here.
const fn given(meter: &'static str, wants: fn(SyntaxKind) -> bool, check: fn(&SyntaxNode, &At<'_, '_>, &mut Sink<'_>)) -> Family {
    Family { meter: Some(meter), kinds: Kinds::Given(wants), check, lints: None }
}

/// A family that has `wants` and `check` and calls [`metered`] for each of its lints.
const fn metering(wants: fn(SyntaxKind) -> bool, check: fn(&SyntaxNode, &At<'_, '_>, &mut Sink<'_>)) -> Family {
    Family { meter: None, kinds: Kinds::Declared(wants), check, lints: None }
}

/// Every family, in the order that the findings at one place are printed in. One without a list (`of`) is run whatever is on.
static FAMILIES: &[Family] = {
    use SyntaxKind as K;
    &[
        declared("flow", flow::wants, |node, at, sink| flow::check(node, at.config, at.outside, &at.one_build, sink)).of(&[
            Lint::BlockScrutinee,
            Lint::BlocksInConditions,
            Lint::CollapsibleIf,
            Lint::EmptyLoop,
            Lint::ExcessiveNesting,
            Lint::IfSameThenElse,
            Lint::InfallibleDestructuringMatch,
            Lint::ManualNoopWaker,
            Lint::ManualRangePatterns,
            Lint::ManualTake,
            Lint::MatchSingleBinding,
            Lint::MisrefactoredAssignOp,
            Lint::NeedlessBoolAssign,
            Lint::NeedlessBorrowedReference,
            Lint::NeedlessIfs,
            Lint::ReserveAfterInitialization,
            Lint::SelfAssignment,
            Lint::SingleElementLoop,
            Lint::SomeFilter,
            Lint::UnusedUnit,
        ]),
        metering(idioms::wants, |node, at, sink| idioms::check(node, at.config, at.outside, sink)).of(&[
            Lint::ApproxConstant,
            Lint::CharsLastCmp,
            Lint::CharsNextCmp,
            Lint::CmpNull,
            Lint::DefaultInsteadOfIterEmpty,
            Lint::ExplicitWrite,
            Lint::ManualCStrLiterals,
            Lint::ModuloOne,
            Lint::NeedlessParensOnRangeLiterals,
            Lint::PrintLiteral,
            Lint::PrintWithNewline,
            Lint::PrintlnEmptyString,
            Lint::UselessConcat,
            Lint::WriteLiteral,
            Lint::WriteWithNewline,
            Lint::WritelnEmptyString,
            Lint::ZeroPtr,
        ]),
        declared("branches", branches::wants, |node, at, sink| branches::check(node, at.config, at.outside, sink))
            .of(&[Lint::SameFunctionsInIfCondition, Lint::UnnestedOrPatterns]),
        declared("doc_markdown", doc_markdown::wants, |node, at, sink| doc_markdown::check(node, at.config, at.outside, sink)).of(&[
            Lint::DocBrokenLink,
            Lint::DocLazyContinuation,
            Lint::DocLinkWithQuotes,
            Lint::DocMarkdown,
            Lint::DocNestedRefdefs,
            Lint::DocOverindentedListItems,
            Lint::EmptyDocs,
        ]),
        declared("imports", imports::wants, |node, at, sink| imports::check(node, at.config, at.outside, sink))
            .of(&[Lint::EnumGlobUse, Lint::WildcardImports]),
        declared("item_lints", item_lints::wants, |node, at, sink| item_lints::check(node, at.config, at.outside, sink)).of(&[
            Lint::BorrowedBox,
            Lint::InitNumberedFields,
            Lint::Linkedlist,
            Lint::NoMangleWithRustAbi,
            Lint::PubUnderscoreFields,
        ]),
        declared("lifetimes", lifetimes::wants, |node, at, sink| lifetimes::check(node, at.config, at.outside, sink)).of(&[
            Lint::ElidableLifetimeNames,
            Lint::ExtraUnusedLifetimes,
            Lint::NeedlessLifetimes,
        ]),
        declared("non_expressive_names", non_expressive_names::wants, |node, at, sink| {
            non_expressive_names::check(node, at.config, at.outside, sink);
        })
        .of(&[Lint::ManySingleCharNames, Lint::SimilarNames]),
        declared("numbers", numbers::wants, |node, at, sink| numbers::check(node, at.config, at.outside, sink)).of(&[
            Lint::CheckedConversions,
            Lint::DoubleComparisons,
            Lint::LegacyNumericConstants,
            Lint::VerboseBitMask,
        ]),
        metering(options::wants, |node, at, sink| options::check(node, at.config, at.outside, sink)).of(&[
            Lint::IneffectiveOpenOptions,
            Lint::MapUnwrapOr,
            Lint::NonsensicalOpenOptions,
            Lint::PermissionsSetReadonlyFalse,
            Lint::SuspiciousOpenOptions,
        ]),
        metering(cognitive::wants, |node, at, sink| cognitive::check(node, at.config, at.own, at.outside, sink))
            .of(&[Lint::CognitiveComplexity, Lint::TooManyLines]),
        metering(uses::wants_functions, |node, at, sink| uses::functions(node, at.config, at.outside, sink)).of(uses::OF_FUNCTIONS),
        metering(uses::wants, |node, at, sink| uses::check(node, at.config, at.outside, sink)).of(uses::OF_LISTS),
        metering(declarations::wants, |node, at, sink| declarations::check(node, at.config, at.outside, sink)).of(&[
            Lint::FnParamsExcessiveBools,
            Lint::OptionOption,
            Lint::RefOptionRef,
            Lint::StructExcessiveBools,
            Lint::StructFieldNames,
            Lint::UnnecessaryLiteralBound,
        ]),
        metering(blocks::wants, |node, at, sink| blocks::check(node, at.config, at.own, at.outside, sink)).of(&[
            Lint::CollapsibleElseIf,
            Lint::IfNotElse,
            Lint::ItemsAfterStatements,
            Lint::ManualAssert,
            Lint::UndocumentedUnsafeBlocks,
        ]),
        metering(panics::wants, |node, at, sink| panics::check(node, at.config, at.own, at.outside, sink)).of(&[
            Lint::FallibleImplFrom,
            Lint::IndexingSlicing,
            Lint::Panic,
            Lint::PanicInResultFn,
            Lint::StringSlice,
            Lint::UnwrapInResult,
        ]),
        declared("bindings", bindings::wants, |node, at, sink| bindings::check(node, at.config, at.outside, sink)).of(&[
            Lint::DisallowedNames,
            Lint::DuplicateUnderscoreArgument,
            Lint::ToplevelRefArg,
        ]),
        declared("mut_from_ref", borrows::wants, |node, at, sink| borrows::check(node, at.outside, sink)).of(&[Lint::MutFromRef]),
        declared("items_after_test_module", test_module::wants, |node, at, sink| test_module::check(node, at.config, at.outside, sink))
            .of(&[Lint::ItemsAfterTestModule]),
        declared("trait_impls", trait_impls::wants, |node, at, sink| trait_impls::check(node, at.config, at.outside, sink)).of(&[
            Lint::PartialeqNeImpl,
            Lint::SerdeApiMisuse,
            Lint::SuspiciousArithmeticImpl,
            Lint::SuspiciousOpAssignImpl,
            Lint::ToStringTraitImpl,
        ]),
        declared("impls", impls::wants, |node, at, sink| impls::check(node, at.config, at.outside, &at.one_build, sink)).of(&[
            Lint::DeriveOrdXorPartialOrd,
            Lint::DerivedHashWithManualEq,
            Lint::ImplHashBorrowWithStrAndBytes,
            Lint::InfallibleTryFrom,
            Lint::ManualAsyncFn,
            Lint::MustUseUnit,
            Lint::NewRetNoSelf,
            Lint::SelfNamedConstructors,
        ]),
        declared("restrictions", restrictions::wants, |node, at, sink| {
            restrictions::check(node, at.config, at.outside, &at.one_build, sink);
        })
        .of(restrictions::LINTS),
        declared("usages", usages::wants, |node, at, sink| usages::check(node, at.config, at.outside, &at.one_build, sink))
            .of(usages::LINTS),
        declared("constructs", constructs::wants, |node, at, sink| constructs::check(node, at.config, at.outside, sink))
            .of(constructs::LINTS),
        declared("calls", calls::wants, |node, at, sink| calls::check(node, at.config, at.outside, sink)).of(calls::LINTS),
        declared("values", values::wants, |node, at, sink| values::check(node, at, sink)).of(values::LINTS),
        declared("trait_names", trait_names::wants, |node, at, sink| trait_names::check(node, at.config, at.outside, sink))
            .of(trait_names::LINTS),
        declared("bounds", bounds::wants, |node, at, sink| bounds::check(node, at.config, at.outside, sink)).of(bounds::LINTS),
        declared("pushes", pushes::wants, |node, at, sink| pushes::check(node, at.config, at.own, at.outside, sink)).of(pushes::LINTS),
        declared("layouts", layouts::wants, |node, at, sink| layouts::check(node, at.config, at.outside, sink)).of(layouts::LINTS),
        declared("std_values", std_values::wants, |node, at, sink| std_values::check(node, at.config, at.outside, sink))
            .of(std_values::LINTS),
        declared("typed", typed::wants, |node, at, sink| typed::check(node, at.config, at.own, at.outside, sink)).of(typed::LINTS),
        declared("arithmetic", arithmetic::wants, |node, at, sink| arithmetic::check(node, at.config, at.own, at.outside, sink))
            .of(arithmetic::LINTS),
        declared("flops", flops::wants, |node, at, sink| flops::check(node, at.config, at.own, at.outside, sink)).of(flops::LINTS),
        declared("shortcuts", shortcuts::wants, |node, at, sink| shortcuts::check(node, at.config, at.own, at.outside, sink))
            .of(shortcuts::LINTS),
        declared("handling", handling::wants, |node, at, sink| handling::check(node, at.config, at.own, at.outside, sink))
            .of(handling::LINTS),
        declared("locals", locals::wants, |node, at, sink| locals::check(node, at.config, at.own, at.outside, sink)).of(locals::LINTS),
        declared("ordering", ordering::wants, |node, at, sink| ordering::check(node, at.config, at.own, at.outside, &at.one_build, sink))
            .of(ordering::LINTS),
        declared("placeholders", placeholders::wants, |node, at, sink| placeholders::check(node, at.config, at.outside, sink))
            .of(placeholders::LINTS),
        declared("mixed_reads", mixed_reads::wants, |node, at, sink| mixed_reads::check(node, at.config, at.outside, sink))
            .of(mixed_reads::LINTS),
        declared("safe_comments", safe_comments::wants, |node, at, sink| {
            safe_comments::check(node, at.config, at.own, at.outside, sink);
        })
        .of(safe_comments::LINTS),
        declared("same_names", same_names::wants, |node, at, sink| same_names::check(node, at.config, at.outside, sink))
            .of(same_names::LINTS),
        declared("wild_enums", wild_enums::wants, |node, at, sink| wild_enums::check(node, at.config, at.own, at.outside, sink))
            .of(wild_enums::LINTS),
        declared("float_consts", float_consts::wants, |node, at, sink| float_consts::check(node, at.config, at.own, at.outside, sink))
            .of(float_consts::LINTS),
        declared("provided_methods", provided_methods::wants, |node, at, sink| {
            provided_methods::check(node, at.config, at.outside, sink);
        })
        .of(provided_methods::LINTS),
        declared("slice_asserts", slice_asserts::wants, |node, at, sink| slice_asserts::check(node, at.config, at.own, at.outside, sink))
            .of(slice_asserts::LINTS),
        declared("tuple_arrays", tuple_arrays::wants, |node, at, sink| tuple_arrays::check(node, at.config, at.own, at.outside, sink))
            .of(tuple_arrays::LINTS),
        declared("implicit_return", tails::wants, |node, at, sink| tails::check(node, at.config, at.own, at.outside, sink))
            .of(tails::LINTS),
        declared("shadowing", shadowing::wants, |node, at, sink| shadowing::check(node, at.config, at.own, at.outside, sink))
            .of(shadowing::LINTS),
        declared("naming", naming::wants, |node, at, sink| naming::check(node, at.config, at.outside, sink)).of(naming::LINTS),
        declared("absolute_paths", absolute_paths::wants, |node, at, sink| absolute_paths::check(node, at.config, at.outside, sink))
            .of(absolute_paths::LINTS),
        declared("std_crates", std_crates::wants, |node, at, sink| std_crates::check(node, at.config, at.own, at.outside, sink))
            .of(std_crates::LINTS),
        declared("self_names", self_names::wants, |node, at, sink| self_names::check(node, at.config, at.outside, sink))
            .of(self_names::LINTS),
        declared("rest_patterns", rest_patterns::wants, |node, at, sink| rest_patterns::check(node, at.config, at.outside, sink))
            .of(rest_patterns::LINTS),
        declared("eq_derives", eq_derives::wants, |node, at, sink| {
            if at.outside.is_none() {
                eq_derives::check(node, at.config, sink);
            }
        })
        .of(eq_derives::LINTS),
        declared("uninhabited", uninhabited::wants, |node, at, sink| uninhabited::check(node, at.config, at.outside, sink))
            .of(uninhabited::LINTS),
        declared("trivial_regex", regexes::wants, |node, at, sink| regexes::check(node, at.config, at.outside, sink)).of(regexes::LINTS),
        declared("groupings", groupings::wants, |node, at, sink| groupings::check(node, at.config, at.outside, sink)).of(groupings::LINTS),
        declared("cases", cases::wants, |node, at, sink| cases::check(node, at.config, at.own, at.outside, sink)).of(cases::LINTS),
        declared("leftovers", leftovers::wants, |node, at, sink| leftovers::check(node, at.config, sink)).of(leftovers::LINTS),
        declared("unused", unused::wants, |node, at, sink| unused::check(node, at.config, at.own, at.outside, sink)).of(unused::LINTS),
        declared("exports", crate::gated::wants, |node, at, sink| {
            if at.outside.is_none() {
                crate::gated::direct(node, at.config, at.own, &mut |lint, at, start, message| sink(lint, at, start, message.into()));
                impls::here(node, at.config, &at.one_build, sink);
            }
        })
        .of(crate::gated::OF_ONE_FILE),
        Family {
            meter: None,
            kinds: Kinds::Given(|kind| kind == K::SOURCE_FILE),
            check: |node, at, sink| {
                if at.outside.is_none() {
                    metered("single_imports", || single_imports::check(node, sink));
                }
            },
            lints: Some(LintSet::of(&[Lint::SingleComponentPathImports])),
        },
        given("pedantic_attributes", |kind| kind == K::ATTR, |node, at, sink| pedantic_attrs::check(node, at.config, sink)).of(&[
            Lint::AllowAttributes,
            Lint::AllowAttributesWithoutReason,
            Lint::IgnoreWithoutReason,
            Lint::InlineAlways,
            Lint::ShouldPanicWithoutExpect,
        ]),
        given("doc_include_without_cfg", |kind| kind == K::ATTR, |node, at, sink| docs::include(node, at.config, sink))
            .of(&[Lint::DocIncludeWithoutCfg]),
        given("literals", |kind| kind == K::LITERAL, |node, at, sink| literals::check(node, at.config, at.outside, sink)).of(&[
            Lint::InconsistentDigitGrouping,
            Lint::LargeDigitGroups,
            Lint::MistypedLiteralSuffixes,
            Lint::MixedCaseHexLiterals,
            Lint::OctalEscapes,
            Lint::UnreadableLiteral,
            Lint::UnusualByteGroupings,
            Lint::ZeroPrefixedLiteral,
        ]),
        given("raw_strings", |kind| kind == K::LITERAL, |node, at, sink| raw_strings::check(node, at.config, sink))
            .of(&[Lint::NeedlessRawStringHashes, Lint::NeedlessRawStrings]),
        given("unicode", |kind| kind == K::LITERAL, |node, at, sink| unicode::check(node, at.outside, sink))
            .of(&[Lint::NonAsciiLiteral, Lint::UnicodeNotNfc]),
        given("invisible_characters", |kind| kind == K::LITERAL, |node, at, sink| invisible::check(node, at.outside, sink))
            .of(&[Lint::InvisibleCharacters]),
        given("tabs_in_doc_comments", |kind| kind == K::DOC_COMMENT, |node, _, sink| items::tabs(node, sink))
            .of(&[Lint::TabsInDocComments]),
        given("doc_breaks", |kind| kind == K::DOC_COMMENT, |node, _, sink| doc_breaks::check(node, sink))
            .of(&[Lint::DocCommentDoubleSpaceLinebreaks]),
        given("bit_masks", |kind| matches!(kind, K::BIN_EXPR | K::IF_EXPR), |node, _, sink| bit_masks::check(node, sink))
            .of(&[Lint::DecimalBitwiseOperands]),
        given(
            "expressions",
            |kind| matches!(kind, K::BIN_EXPR | K::CALL_EXPR | K::IF_EXPR | K::METHOD_CALL_EXPR | K::PAREN_EXPR),
            |node, at, sink| expressions::check(node, at.outside, sink),
        )
        .of(&[
            Lint::DoubleParens,
            Lint::IntPlusOne,
            Lint::MultiAssignments,
            Lint::NeedlessElse,
            Lint::OptionEnvUnwrap,
            Lint::Precedence,
            Lint::PrecedenceBits,
        ]),
        given(
            "formatting",
            |kind| matches!(kind, K::ARRAY_EXPR | K::BIN_EXPR | K::IF_EXPR),
            |node, at, sink| {
                formatting::check(node, at.outside, sink);
            },
        )
        .of(&[
            Lint::PossibleMissingComma,
            Lint::PossibleMissingElse,
            Lint::SuspiciousAssignmentFormatting,
            Lint::SuspiciousElseFormatting,
            Lint::SuspiciousUnaryOpFormatting,
        ]),
        given(
            "almost_complete_range",
            |kind| matches!(kind, K::RANGE_EXPR | K::RANGE_PAT),
            |node, _, sink| {
                patterns::almost_complete_range(node, sink);
            },
        )
        .of(&[Lint::AlmostCompleteRange]),
        given(
            "patterns",
            |kind| matches!(kind, K::IDENT_PAT | K::RECORD_PAT | K::SLICE_PAT | K::TUPLE_PAT | K::TUPLE_STRUCT_PAT),
            |node, at, sink| patterns::check(node, at.config, at.outside, sink),
        )
        .of(&[Lint::RedundantAtRestPattern, Lint::RedundantPattern, Lint::UnneededWildcardPattern]),
        given("let_with_type_underscore", |kind| kind == K::LET_STMT, |node, _, sink| items::underscore_type(node, sink))
            .of(&[Lint::LetWithTypeUnderscore]),
        given(
            "underscores",
            |kind| matches!(kind, K::LET_STMT | K::MATCH_ARM | K::PARAM),
            |node, at, sink| {
                underscores::check(node, at.outside, sink);
            },
        )
        .of(&[Lint::JustUnderscoresAndDigits]),
        given("builtin_type_shadow", |kind| kind == K::TYPE_PARAM, |node, _, sink| items::builtin_type_shadow(node, sink))
            .of(&[Lint::BuiltinTypeShadow]),
        given("needless_arbitrary_self_type", |kind| kind == K::SELF_PARAM, |node, _, sink| items::arbitrary_self_type(node, sink))
            .of(&[Lint::NeedlessArbitrarySelfType]),
        given(
            "macro_definitions",
            |kind| matches!(kind, K::MACRO_DEF | K::MACRO_RULES),
            |node, at, sink| {
                macro_calls::definition(node, at.config, sink);
            },
        )
        .of(&[Lint::CrateInMacroDef, Lint::NonstandardMacroBraces]),
        given("multiple_bound_locations", |kind| kind == K::FN, |node, _, sink| items::bound_locations(node, sink))
            .of(&[Lint::MultipleBoundLocations]),
        given(
            "redundant_static_lifetimes",
            |kind| matches!(kind, K::CONST | K::STATIC),
            |node, at, sink| {
                items::static_lifetimes(node, at.config, sink);
            },
        )
        .of(&[Lint::RedundantStaticLifetimes]),
        given("unsafe_removed_from_name", |kind| kind == K::USE, |node, _, sink| items::unsafe_removed(node, sink))
            .of(&[Lint::UnsafeRemovedFromName]),
        given("needless_pub_self", attributes::is_item_kind, |node, _, sink| items::pub_self(node, sink)).of(&[Lint::NeedlessPubSelf]),
        given("empty_lines", attributes::is_item_kind, |node, _, sink| empty_lines::check(node, sink))
            .of(&[Lint::EmptyLineAfterDocComments, Lint::EmptyLineAfterOuterAttr]),
    ]
};

/// The lints that compare all the names of a function, which costs more than the others together: in what a macro writes they are run
/// on a function that its call gave whole.
const OF_A_WHOLE: LintSet = LintSet::of(&[Lint::ManySingleCharNames, Lint::SimilarNames]);

/// The families of each kind of node, by its number.
static BY_KIND: LazyLock<Vec<Vec<&'static Family>>> = LazyLock::new(by_kind);

fn by_kind() -> Vec<Vec<&'static Family>> {
    let kinds = (0..=SyntaxKind::__LAST as u16).map(SyntaxKind::from);
    kinds.map(|kind| FAMILIES.iter().filter(|f| f.kinds.has(kind, false)).collect()).collect()
}

/// The meters of the families that say their lints, without those that a call in [`lint`] or a file's outline counts for too.
#[cfg(test)]
pub(crate) fn listed_meters() -> Vec<&'static str> {
    let shared = ["exports", "invisible_characters", "pedantic_attributes", "unicode"];
    FAMILIES.iter().filter(|f| f.lints.is_some()).filter_map(|f| f.meter).filter(|m| !shared.contains(m)).collect()
}

/// Is a lint of this module for a node of `kind` in a macro's arguments?
pub(crate) fn wants_in_arguments(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::ATTR | SyntaxKind::MACRO_CALL) || !BY_KIND[kind as usize].is_empty() || walk::every_kind()
}

/// Is a lint of this module that is among `on` for a node of `kind` in what a macro of the file writes?
pub(crate) fn wants_in_expansions(kind: SyntaxKind, on: &LintSet) -> bool {
    let has = |family: &&Family| family.lints.as_ref().is_some_and(|lints| lints.meets(on));
    kind == SyntaxKind::MACRO_CALL || attributes::wants(kind) || BY_KIND[kind as usize].iter().any(has)
}

/// Is a lint of this module for a node of `kind` in a file?
pub(crate) fn wants(kind: SyntaxKind) -> bool {
    wants_in_arguments(kind) || attributes::wants(kind)
}

/// Run on `node` itself the lints for its kind. `outside` is the macro call whose arguments `node` is in.
fn check(node: &SyntaxNode, config: &Config, own: &arguments::OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut BuildSink<'_>) {
    let at = At { config, own, outside, one_build: OneBuild::default() };
    let run = |family: &Family, sink: &mut BuildSink<'_>| {
        // One that doesn't say its lints has none that are for what a macro writes.
        if !family.is_on(&config.on) || own.is_within() && family.lints.is_none() {
            return;
        }
        if family.lints.as_ref().is_some_and(|lints| lints.meets(&OF_A_WHOLE)) && own.is_written(node) {
            return;
        }
        let one_build = &at.one_build;
        let sink = &mut |lint: Lint, at: &SyntaxNode, start: TextSize, message: Cow<'static, str>| {
            debug_assert!(
                family.lints.as_ref().is_none_or(|lints| lints.has(lint)),
                "`{}` is not among the lints that FAMILIES says of its family (`of`)",
                lint.name()
            );
            sink(lint, at, start, message, one_build.0.get());
        };
        match family.meter {
            Some(meter) => metered(meter, || (family.check)(node, &at, sink)),
            None => (family.check)(node, &at, sink),
        }
    };
    if walk::every_kind() {
        FAMILIES.iter().filter(|f| f.kinds.has(node.kind(), true)).for_each(|family| run(family, sink));
        return;
    }
    for family in &BY_KIND[node.kind() as usize] {
        run(family, sink);
    }
}

/// What says of a name whether the file `root` gives it a meaning of its own, or imports it from another crate than std.
pub(crate) fn declared_in(root: &SyntaxNode) -> impl Fn(&str) -> bool + use<> {
    let facts = options::facts::facts(root, None);
    move |name| facts.declares(name)
}

/// Does the file `root` give the name `Result` to something else than std's, or an alias of it? An expansion doesn't show that.
pub(crate) fn has_another_result(root: &SyntaxNode) -> bool {
    panics::result_fn::is_another_s("Result", &options::facts::facts(root, None))
}

/// Is `node` where a constant is computed, a `const fn` too?
pub(crate) fn is_in_const(node: &SyntaxNode) -> bool {
    idioms::in_const(node, None)
}

/// Is `lint` one of the doc lints, which read the docs of a node and its attributes together?
pub(crate) fn is_doc_lint(lint: Lint) -> bool {
    matches!(
        lint,
        Lint::DocMarkdown
            | Lint::DocLazyContinuation
            | Lint::DocOverindentedListItems
            | Lint::DocNestedRefdefs
            | Lint::DocLinkCode
            | Lint::DocLinkWithQuotes
            | Lint::DocBrokenLink
            | Lint::DocParagraphsMissingPunctuation
            | Lint::EmptyDocs
    )
}

/// Does a token of `node` satisfy `wanted`, given its kind as a number (`SyntaxKind::X as u16`) and its text? It looks in the
/// green tree, which allocates nothing: a lint that has something to say only where a word or a sign is written asks here
/// first, and the walk that would make a tree of nodes is for the few places that have it.
pub(crate) fn any_token(node: &SyntaxNode, mut wanted: impl FnMut(u16, &str) -> bool) -> bool {
    let green = node.green();
    let mut stack = vec![green.children()];
    while let Some(children) = stack.last_mut() {
        match children.next() {
            Some(NodeOrToken::Node(child)) => stack.push(child.children()),
            Some(NodeOrToken::Token(token)) => {
                if wanted(token.kind().0, token.text()) {
                    return true;
                }
            }
            None => {
                stack.pop();
            }
        }
    }
    false
}

/// The kinds of the attributes and doc comments before what else is in `node`, read off its green tree, which allocates nothing.
fn leading(node: &SyntaxNode) -> impl Iterator<Item = SyntaxKind> {
    let kinds = node.green().children().filter_map(|c| c.into_node().map(|n| SyntaxKind::from(n.kind().0)));
    kinds.take_while(|kind| matches!(kind, SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT))
}

/// The first token before `node` that is no whitespace.
fn before(node: &SyntaxNode) -> Option<SyntaxToken> {
    std::iter::successors(node.first_token()?.prev_token(), SyntaxToken::prev_token).find(|t| t.kind() != SyntaxKind::WHITESPACE)
}

/// The first token after `node` that is no whitespace.
fn after(node: &SyntaxNode) -> Option<SyntaxToken> {
    std::iter::successors(node.last_token()?.next_token(), SyntaxToken::next_token).find(|t| t.kind() != SyntaxKind::WHITESPACE)
}

/// What is written between two children of one node.
fn between(first: &SyntaxNode, second: &SyntaxNode) -> String {
    let next = std::iter::successors(first.next_sibling_or_token(), SyntaxElement::next_sibling_or_token);
    let mut out = String::new();
    for element in next.take_while(|e| e.as_node() != Some(second)) {
        match element {
            NodeOrToken::Node(node) => out.push_str(&node.text().to_string()),
            NodeOrToken::Token(token) => out.push_str(token.text()),
        }
    }
    out
}

/// `r#type` is the name `type`.
pub(crate) fn bare(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

/// The lints of this module in the tests of its files.
#[cfg(test)]
mod tests {
    use crate::{Config, Level, Lint, lint_source};

    /// Where (line and column, from 1) and what `lint` finds in `text`.
    pub(super) fn found(lint: Lint, text: &str) -> Vec<(u32, u32, String)> {
        let mut config = Config::default();
        for &other in Lint::ALL {
            config.set(other, Level::Allow);
        }
        config.set(lint, Level::Warn);
        lint_source(text, &config).into_iter().map(|f| (f.line, f.column, f.message)).collect()
    }

    /// The places alone.
    pub(super) fn places(lint: Lint, text: &str) -> Vec<(u32, u32)> {
        found(lint, text).into_iter().map(|(line, column, _)| (line, column)).collect()
    }

    /// `lint`'s places in `text` with `config`, the other lints allowed.
    pub(super) fn places_with(lint: Lint, text: &str, mut config: Config) -> Vec<(u32, u32)> {
        for &other in Lint::ALL {
            config.set(other, Level::Allow);
        }
        config.set(lint, Level::Warn);
        lint_source(text, &config).into_iter().map(|f| (f.line, f.column)).collect()
    }

    #[test]
    fn an_attribute_that_nagz_does_not_know_is_not_a_test_for_the_levels() {
        // A macro's attribute on a function, or on an `impl`: the crate's `cfg_attr(not(test), deny(..))` is what it is under.
        let text = "#![cfg_attr(not(test), deny(clippy::unwrap_used))]\n#[instrument]\npub fn b(x: Option<u8>) -> u8 { x.unwrap() }\n#[instrument]\nimpl S {\n    pub fn m(x: Option<u8>) -> u8 { x.unwrap() }\n}\n";
        let mut config = Config::default();
        config.set(Lint::UnwrapUsed, Level::Warn);
        let found: Vec<_> = lint_source(text, &config).into_iter().map(|f| (f.line, f.level)).collect();
        assert_eq!(found, [(3, Level::Warn), (3, Level::Deny), (6, Level::Warn), (6, Level::Deny)]);
    }

    #[test]
    fn only_an_unknown_attribute_on_a_function_may_make_a_test() {
        let mut config = Config::default();
        config.allow_unwrap_in_tests = true;
        let unwrap = |text: &str| places_with(Lint::UnwrapUsed, text, config.clone());
        // The function's own, which may be a macro that makes a test; not an `impl`'s, a module's or the crate's.
        assert_eq!(unwrap("#[rstest]\nfn f(x: Option<u8>) { x.unwrap(); }\n"), []);
        assert_eq!(unwrap("#[instrument]\nimpl S {\n    fn m(x: Option<u8>) { x.unwrap(); }\n}\n"), [(3, 27)]);
        assert_eq!(unwrap("#[instrument]\nmod m {\n    fn m(x: Option<u8>) { x.unwrap(); }\n}\n"), [(3, 27)]);
        for attr in [
            "recursion_limit = \"256\"",
            "type_length_limit = \"256\"",
            "windows_subsystem = \"windows\"",
            "crate_type = \"lib\"",
            "crate_name = \"a\"",
        ] {
            assert_eq!(unwrap(&format!("#![{attr}]\nfn f(x: Option<u8>) {{ x.unwrap(); }}\n")), [(2, 23)], "{attr}");
        }
        assert_eq!(unwrap("#[test]\nfn f(x: Option<u8>) { x.unwrap(); }\n"), []);
        assert_eq!(unwrap("#[tokio::test]\nasync fn f(x: Option<u8>) { x.unwrap(); }\n"), []);
    }

    #[test]
    fn explicit_write_and_dbg_are_found_under_an_unknown_attribute_of_an_impl() {
        let write = "#[instrument]\nimpl S {\n    fn m() { writeln!(std::io::stdout(), \"a\").unwrap(); }\n}\n";
        assert_eq!(places_with(Lint::ExplicitWrite, write, Config::default()), [(3, 14)]);
        let mut config = Config::default();
        config.allow_dbg_in_tests = true;
        let dbg = "#![recursion_limit = \"256\"]\n#[instrument]\nimpl S {\n    fn m() { dbg!(1); }\n}\n";
        assert_eq!(places_with(Lint::DbgMacro, dbg, config).len(), 1);
    }

    #[test]
    fn no_cut_of_a_file_makes_it_panic() {
        let src = "/// a\tb\n\n#[inline]\npub(self) fn f<u8: A>(self: &Self, _1: &'static u8) where u8: B { if ((a)) {} else {} if b {} g((1_23_456, 0xaB)); a =- 1 &- 2; [1\n- 2]; let (a @ _, _, ..): _ = \"\\033\"; 'a'..'z'; vec!((a), b << 1 + 1); m!(); use a::unsafe_b as c; macro_rules! m { () => { crate::a; vec!() } } }\n";
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        assert!(lint_source(src, &config).len() > 15);
        for (end, _) in src.char_indices() {
            let _ = lint_source(&src[..end], &config);
            let _ = lint_source(&src[end..], &config);
        }
    }
}
