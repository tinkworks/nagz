//! Questions of a whole file that most nodes need not ask: read off its green tokens, without making a node of the tree, and
//! kept for the file's other questions.

use crate::Lint;
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::cell::Cell;

/// Where `word`, of three different ASCII letters, is in `text`, also in a longer word. It is for what every file is asked:
/// most bytes are stepped over, by how far a `word` can start after the ones looked at.
pub(crate) fn places(text: &str, word: [u8; 3]) -> impl Iterator<Item = usize> {
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        while let Some(last) = bytes.get(at + 2) {
            let from = at;
            at += if *last == word[1] {
                1
            } else if *last == word[0] {
                2
            } else {
                3
            };
            if *last == word[2] && bytes[from..].starts_with(&word) {
                return Some(from);
            }
        }
        None
    })
}

/// Names that a file may have, which a lint needs to know of before it looks at the many nodes that could be its.
#[derive(Clone, Copy)]
pub(crate) struct Names {
    /// An identifier `exit` is somewhere: a call of `std::process::exit` has one, however it is imported.
    pub(crate) exit: bool,
    /// An identifier `cognitive_complexity` is somewhere, as in an attribute that sets a threshold.
    pub(crate) cognitive_complexity: bool,
    /// `Option as ..` is somewhere: an import that gives `Option` another name.
    pub(crate) option_renamed: bool,
    /// Which of [`ON_DEMAND`] the file names, a bit for each: an attribute that sets the level of one does.
    on_demand: Bits,
    /// Four slashes are in a token: every comment that starts with them, which nearly no file has, and some strings.
    pub(crate) four_slashes: bool,
    /// The name of a constant isn't in upper case, which few files have.
    pub(crate) odd_constant: bool,
    /// A crate is seen to have the file as a module. Any other may be in one by an `include!`, where names come from what is around that.
    pub(crate) is_module: bool,
    /// A crate is seen to load the file by a `mod`: it isn't only the root of the crates that have it.
    pub(crate) has_a_mod: bool,
}

/// Lints that are off unless something turns them on and that look at much that most files have, such as every index: they
/// don't look where nothing does ([`wanted`]).
pub(crate) const ON_DEMAND: &[Lint] = &[
    Lint::AbsolutePaths,
    Lint::AllocInsteadOfCore,
    Lint::ArbitrarySourceItemOrdering,
    Lint::AsConversions,
    Lint::AsPointerUnderscore,
    Lint::AsPtrCastMut,
    Lint::AsUnderscore,
    Lint::AssertionsOnResultStates,
    Lint::BigEndianBytes,
    Lint::CfgNotTest,
    Lint::ClearWithDrain,
    Lint::CloneOnRefPtr,
    Lint::CollectionIsNeverRead,
    Lint::CreateDir,
    Lint::DebugAssertWithMutCall,
    Lint::DecimalLiteralRepresentation,
    Lint::DefaultUnionRepresentation,
    Lint::DerefBySlicing,
    Lint::DerivePartialEqWithoutEq,
    Lint::DocIncludeWithoutCfg,
    Lint::DocLinkCode,
    Lint::DocParagraphsMissingPunctuation,
    Lint::ElseIfWithoutElse,
    Lint::EmptyDrop,
    Lint::EmptyEnumVariantsWithBrackets,
    Lint::EmptyEnums,
    Lint::EmptyStructsWithBrackets,
    Lint::EquatableIfLet,
    Lint::ErrorImplError,
    Lint::ExpectUsed,
    Lint::FallibleImplFrom,
    Lint::FieldScopedVisibilityModifiers,
    Lint::FiletypeIsFile,
    Lint::FloatArithmetic,
    Lint::FloatCmpConst,
    Lint::FnToNumericCastAny,
    Lint::FormatPushString,
    Lint::GetUnwrap,
    Lint::HostEndianBytes,
    Lint::IfThenSomeElseNone,
    Lint::ImplTraitInParams,
    Lint::ImplicitReturn,
    Lint::ImpreciseFlops,
    Lint::IndexingSlicing,
    Lint::InfiniteLoop,
    Lint::InlineTraitBounds,
    Lint::IntegerDivision,
    Lint::IntegerDivisionRemainderUsed,
    Lint::IterOnEmptyCollections,
    Lint::IterOnSingleItems,
    Lint::IterOverHashType,
    Lint::IterWithDrain,
    Lint::LetUnderscoreUntyped,
    Lint::LiteralStringWithFormattingArgs,
    Lint::LittleEndianBytes,
    Lint::LossyFloatLiteral,
    Lint::MapErrIgnore,
    Lint::MapWithUnusedArgumentOverRanges,
    Lint::MemForget,
    Lint::MinIdentChars,
    Lint::MissingAssertMessage,
    Lint::MissingAssertsForIndexing,
    Lint::MissingErrorsDoc,
    Lint::MissingPanicsDoc,
    Lint::MissingTraitMethods,
    Lint::MixedReadWriteInExpression,
    Lint::ModuloArithmetic,
    Lint::MutexAtomic,
    Lint::MutexInteger,
    Lint::NeedlessTypeCast,
    Lint::NonZeroSuggestions,
    Lint::Panic,
    Lint::PanicInResultFn,
    Lint::PartialPubFields,
    Lint::PathBufPushOverwrite,
    Lint::PathbufInitThenPush,
    Lint::PointerFormat,
    Lint::PrecedenceBits,
    Lint::PubUse,
    Lint::PubWithShorthand,
    Lint::PubWithoutShorthand,
    Lint::QuestionMarkUsed,
    Lint::ReadZeroByteVec,
    Lint::RedundantTestPrefix,
    Lint::RedundantTypeAnnotations,
    Lint::RefPatterns,
    Lint::RenamedFunctionParams,
    Lint::RestPatInFullyBoundStructs,
    Lint::RestPatternAccessibleField,
    Lint::ReturnAndThen,
    Lint::SameNameMethod,
    Lint::SearchIsSome,
    Lint::SemicolonInsideBlock,
    Lint::SemicolonOutsideBlock,
    Lint::SeparatedLiteralSuffix,
    Lint::SetContainsOrInsert,
    Lint::ShadowReuse,
    Lint::ShadowSame,
    Lint::ShadowUnrelated,
    Lint::SingleCharLifetimeNames,
    Lint::SingleOptionMap,
    Lint::StdInsteadOfAlloc,
    Lint::StdInsteadOfCore,
    Lint::StrToString,
    Lint::StringAdd,
    Lint::StringAddAssign,
    Lint::StringLitAsBytes,
    Lint::StringLitCharsAny,
    Lint::StringSlice,
    Lint::SuboptimalFlops,
    Lint::SuspiciousOperationGroupings,
    Lint::SuspiciousXorUsedAsPow,
    Lint::TestsOutsideTestModule,
    Lint::TooLongFirstDocParagraph,
    Lint::TrailingEmptyArray,
    Lint::TraitDuplicationInBounds,
    Lint::TryErr,
    Lint::TrivialRegex,
    Lint::TupleArrayConversions,
    Lint::TypeRepetitionInBounds,
    Lint::Unimplemented,
    Lint::UninhabitedReferences,
    Lint::UnnecessaryRestPattern,
    Lint::UnnecessarySafetyComment,
    Lint::UnnecessarySafetyDoc,
    Lint::UnnecessarySelfImports,
    Lint::UnnecessaryStructInitialization,
    Lint::UnneededFieldPattern,
    Lint::Unreachable,
    Lint::UnseparatedLiteralSuffix,
    Lint::UnusedPeekable,
    Lint::UnusedResultOk,
    Lint::UnusedRounding,
    Lint::UnwrapInResult,
    Lint::UseDebug,
    Lint::UseSelf,
    Lint::UselessLetIfSeq,
    Lint::VerboseFileReads,
    Lint::WhileFloat,
    Lint::WildcardEnumMatchArm,
];

/// A set of [`ON_DEMAND`], by their places in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Bits([u128; 2]);

impl Bits {
    const NONE: Bits = Bits([0; 2]);

    /// The one at the place `at`. One past the end doesn't compile where this is a constant.
    const fn one(at: usize) -> Bits {
        let mut bits = [0; 2];
        bits[at / 128] = 1 << (at % 128);
        Bits(bits)
    }

    const fn with(self, other: Bits) -> Bits {
        Bits([self.0[0] | other.0[0], self.0[1] | other.0[1]])
    }

    const fn meets(self, other: Bits) -> bool {
        self.0[0] & other.0[0] != 0 || self.0[1] & other.0[1] != 0
    }
}

/// All of [`ON_DEMAND`].
const ALL_ON_DEMAND: Bits = on_demand(ON_DEMAND);

/// The bits of `lints`. One that isn't in [`ON_DEMAND`] doesn't compile where this is a constant.
const fn on_demand(lints: &[Lint]) -> Bits {
    let mut bits = Bits::NONE;
    let mut i = 0;
    while i < lints.len() {
        let mut at = 0;
        while ON_DEMAND[at] as usize != lints[i] as usize {
            at += 1;
        }
        bits = bits.with(Bits::one(at));
        i += 1;
    }
    bits
}

/// Some of [`ON_DEMAND`], to ask of all of them at once: a constant.
#[derive(Clone, Copy)]
pub(crate) struct Demand(Bits);

impl Demand {
    pub(crate) const fn of(lints: &[Lint]) -> Demand {
        Demand(on_demand(lints))
    }

    /// May one of them be reported in the file that is being linted?
    pub(crate) fn is_there(self) -> bool {
        names().on_demand.meets(self.0)
    }

    /// Those that the file `root` names, and those that something outside of it may report in it, which `on` says.
    pub(crate) fn in_file(root: &SyntaxNode, on: impl Fn(Lint) -> bool) -> Demand {
        Demand(read(root).on_demand).and(on)
    }

    /// These, and those that `on` is true of.
    pub(crate) fn and(self, on: impl Fn(Lint) -> bool) -> Demand {
        Demand(ON_DEMAND.iter().enumerate().filter(|(_, l)| on(**l)).fold(self.0, |bits, (i, _)| bits.with(Bits::one(i))))
    }
}

thread_local! {
    /// The names of the file that is being linted on this thread; all of them, where none is.
    static CURRENT: Cell<Names> = const { Cell::new(Names { exit: true, cognitive_complexity: true, option_renamed: true, four_slashes: true, odd_constant: true, is_module: true, has_a_mod: true, on_demand: ALL_ON_DEMAND }) };
    /// How many times a file was entered on this thread.
    static ENTERED: Cell<u64> = const { Cell::new(0) };
}

/// Which file of this thread's walk is being linted: it changes when [`enter`] is called, so a lint can drop what it kept of
/// the file before.
pub(crate) fn file_number() -> u64 {
    ENTERED.with(Cell::get)
}

/// Read the names of the file `root` once, for the nodes in it that ask [`names`]: a lint that needs them looks at many nodes,
/// and walking up the tree to the file for each would cost more than the lint does.
/// `is_module` is [`Names::is_module`], `has_a_mod` is [`Names::has_a_mod`], and `on` says whether something outside the file may report one of [`ON_DEMAND`] in it.
pub(crate) fn enter(root: &SyntaxNode, of: (bool, bool), on: impl Fn(Lint) -> bool) {
    enter_with(root, of, Demand(Bits::NONE).and(on));
}

/// As [`enter`], with the lints that something outside of `root` may report in it as `on`.
pub(crate) fn enter_with(root: &SyntaxNode, (is_module, has_a_mod): (bool, bool), on: Demand) {
    let mut names = Names { is_module, has_a_mod, ..read(root) };
    names.on_demand = names.on_demand.with(on.0);
    CURRENT.with(|c| c.set(names));
    ENTERED.with(|n| n.set(n.get() + 1));
}

/// May `lint`, one of [`ON_DEMAND`], be reported in the file that is being linted?
pub(crate) fn wanted(lint: Lint) -> bool {
    ON_DEMAND.iter().position(|l| *l == lint).is_none_or(|i| names().on_demand.meets(Bits::one(i)))
}

/// Which of [`ON_DEMAND`] `word` names after `clippy::`.
fn named_on_demand(word: &str) -> Bits {
    // The groups that they are in.
    if matches!(word, "nursery" | "pedantic" | "restriction") {
        return ALL_ON_DEMAND;
    }
    let word = crate::old_names::bare(word);
    ON_DEMAND.iter().position(|l| l.name().strip_prefix("clippy::") == Some(word)).map_or(Bits::NONE, Bits::one)
}

/// The names of the file that is being linted.
pub(crate) fn names() -> Names {
    CURRENT.with(Cell::get)
}

/// Is the file that is being linted the root of a crate, and no module of one?
pub(crate) fn is_the_root() -> bool {
    let names = names();
    names.is_module && !names.has_a_mod
}

fn read(root: &SyntaxNode) -> Names {
    let mut names = Names {
        exit: false,
        cognitive_complexity: false,
        option_renamed: false,
        four_slashes: false,
        odd_constant: false,
        is_module: true,
        has_a_mod: true,
        on_demand: Bits::NONE,
    };
    // The last word that is not trivia is `Option`, so that an `as` after it renames it.
    let mut after_option = false;
    // The last name is `clippy`: a lint's may follow.
    let mut after_clippy = false;
    let green = root.green();
    let mut stack = vec![green.children()];
    while let Some(children) = stack.last_mut() {
        let Some(child) = children.next() else {
            stack.pop();
            continue;
        };
        match child {
            NodeOrToken::Node(n) => {
                names.odd_constant |= n.kind().0 == SyntaxKind::CONST as u16 && super::cases::is_odd_constant(n);
                stack.push(n.children());
            }
            NodeOrToken::Token(t) => {
                let kind = SyntaxKind::from(t.kind().0);
                if kind == SyntaxKind::AS_KW && after_option {
                    names.option_renamed = true;
                }
                names.four_slashes |= t.text().contains("////");
                if !kind.is_trivia() {
                    after_option = kind == SyntaxKind::IDENT && t.text() == "Option";
                }
                if kind == SyntaxKind::IDENT {
                    match t.text() {
                        "exit" => names.exit = true,
                        "cognitive_complexity" => names.cognitive_complexity = true,
                        word if after_clippy => names.on_demand = names.on_demand.with(named_on_demand(word)),
                        _ => {}
                    }
                    after_clippy = t.text() == "clippy";
                }
            }
        }
    }
    names
}

/// Is there an identifier `name` in `node`?
pub(crate) fn has_ident(node: &SyntaxNode, name: &str) -> bool {
    any_ident(node, |ident| ident == name)
}

/// Is there an identifier in `node` that `wanted` is true of?
pub(crate) fn any_ident(node: &SyntaxNode, wanted: impl Fn(&str) -> bool) -> bool {
    let green = node.green();
    let mut stack = vec![green.children()];
    while let Some(children) = stack.last_mut() {
        let Some(child) = children.next() else {
            stack.pop();
            continue;
        };
        match child {
            NodeOrToken::Node(n) => stack.push(n.children()),
            NodeOrToken::Token(t) => {
                if SyntaxKind::from(t.kind().0) == SyntaxKind::IDENT && wanted(t.text()) {
                    return true;
                }
            }
        }
    }
    false
}

/// Is there an `as` right after an identifier in `node` that `wanted` is true of, as in a `use` that gives it another name?
pub(crate) fn renames(node: &SyntaxNode, wanted: impl Fn(&str) -> bool) -> bool {
    let green = node.green();
    let mut stack = vec![green.children()];
    let mut last = None;
    while let Some(children) = stack.last_mut() {
        let Some(child) = children.next() else {
            stack.pop();
            continue;
        };
        match child {
            NodeOrToken::Node(n) => stack.push(n.children()),
            NodeOrToken::Token(t) => {
                let kind = SyntaxKind::from(t.kind().0);
                if kind == SyntaxKind::AS_KW && last.is_some_and(&wanted) {
                    return true;
                }
                if !kind.is_trivia() {
                    last = (kind == SyntaxKind::IDENT).then(|| t.text());
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{ALL_ON_DEMAND, Bits, ON_DEMAND, named_on_demand};

    #[test]
    fn each_lint_on_demand_has_its_bit() {
        for (i, lint) in ON_DEMAND.iter().enumerate() {
            assert_eq!(named_on_demand(lint.name().trim_start_matches("clippy::")), Bits::one(i), "{}", lint.name());
            // A name for its group turns every one of them on.
            let [group] = lint.groups() else { panic!("{} is in one group", lint.name()) };
            assert_eq!(named_on_demand(group.trim_start_matches("clippy::")), ALL_ON_DEMAND, "{}", lint.name());
        }
        assert_eq!(ALL_ON_DEMAND.0.map(u128::count_ones).iter().sum::<u32>() as usize, ON_DEMAND.len());
    }
}
