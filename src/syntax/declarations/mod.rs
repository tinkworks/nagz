//! What items declare: the bool, option and name lints of structs and functions. Ported from clippy's source (rust-clippy at `rust-1.100.0`).

mod bools;
mod literal_bound;
mod names;
mod reach;
mod types;

use super::{Place, Sink};
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::STRUCT
            | SyntaxKind::FN
            | SyntaxKind::REF_TYPE
            | SyntaxKind::RECORD_FIELD
            | SyntaxKind::TUPLE_FIELD
            | SyntaxKind::CONST
            | SyntaxKind::STATIC
            | SyntaxKind::TYPE_ALIAS
    )
}

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::STRUCT => {
            metered("excessive_bools", || bools::structure(node, config, sink));
            metered("struct_field_names", || names::check(node, config, sink));
        }
        SyntaxKind::FN => {
            metered("excessive_bools", || bools::function(node, config, sink));
            metered("unnecessary_literal_bound", || literal_bound::check(node, sink));
        }
        _ => {}
    }
    if matches!(
        node.kind(),
        SyntaxKind::REF_TYPE
            | SyntaxKind::FN
            | SyntaxKind::RECORD_FIELD
            | SyntaxKind::TUPLE_FIELD
            | SyntaxKind::CONST
            | SyntaxKind::STATIC
            | SyntaxKind::TYPE_ALIAS
    ) {
        metered("option_types", || types::check(node, config, outside, sink));
    }
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::StructExcessiveBools | Lint::FnParamsExcessiveBools => {
            "a `bool` that a `type` alias, a generic parameter named `bool` or `std::primitive::bool` writes isn't counted; a `repr` under a \
             `cfg_attr` is taken to be there; an item that a macro writes, and in the arguments of a macro that isn't std's"
        }
        Lint::StructFieldNames => {
            "a field that is `bool` by a `type` alias is taken for another type, so a struct of those is reported; whether a field is \
             exported (with `avoid-breaking-exported-api`) is only known as far as the file says: a `pub` field of a `pub` struct is taken to be, \
             whatever the modules that reach the file; an item that a macro writes, and in the arguments of a macro that isn't std's"
        }
        Lint::OptionOption => {
            "an `Option` behind a `type` alias, or one that a glob of a module that the file does not hold (`use self::m::*`, `use crate::m::*`) may give, which is the whole file left alone; whether an item is exported (with \
             `avoid-breaking-exported-api`) is only known as far as the file says: a `pub` item of a `pub` module of the file, or of a module that \
             a `pub use` may re-export, is taken to be, whatever the modules that reach the file; inside `Box<..>`, `Rc<..>`, `Arc<..>`, \
             `Vec<..>` or `Cow<..>` of a smart pointer, a collection or a reference, which another lint of clippy may report and so stop at, a \
             type is not looked into; an item that a macro writes, and in the arguments of a macro that isn't std's"
        }
        Lint::RefOptionRef => {
            "an `Option` behind a `type` alias, or one that a glob of a module that the file does not hold (`use self::m::*`, `use crate::m::*`) may give, which is the whole file left alone; a type in an item that a macro writes, and in the \
             arguments of a macro that isn't std's"
        }
        _ => {
            "a body whose tail or `return` is a macro that expands to a string literal (`concat!`, `stringify!`) isn't taken for a literal, and \
             a macro that isn't std's in the body, which may hide a `return`, makes the function left alone; `str` is taken for the primitive \
             type; a function that a macro writes"
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Config, Level, Lint, lint_source};

    /// Where (line, column) `lint` finds in `text`, with `config` changed by `set`.
    pub(super) fn at(lint: Lint, set: impl FnOnce(&mut Config), text: &str) -> Vec<(u32, u32)> {
        let mut config = Config::default();
        for &other in Lint::ALL {
            config.set(other, Level::Allow);
        }
        config.set(lint, Level::Warn);
        set(&mut config);
        lint_source(text, &config).into_iter().map(|f| (f.line, f.column)).collect()
    }

    pub(super) fn places(lint: Lint, text: &str) -> Vec<(u32, u32)> {
        at(lint, |_| {}, text)
    }

    #[test]
    fn four_bools_in_a_struct() {
        assert_eq!(places(Lint::StructExcessiveBools, "struct S { a: bool, b: bool, c: bool, d: bool }"), [(1, 1)]);
        assert_eq!(places(Lint::StructExcessiveBools, "struct S { a: bool, b: bool, c: bool }"), []);
    }

    /// Each input has one thing `n` times. With four times as many, the steps grow by about four: by sixteen if each
    /// looks at all the others.
    #[test]
    fn the_steps_grow_with_the_size() {
        use crate::work::steps;
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 4] = [
            ("pub items of a private module beside pub uses", |n| {
                let items: String = (0..n).map(|i| format!("pub struct S{i} {{ pub a: Option<Option<u8>> }}\n")).collect();
                let uses: String = (0..n).map(|i| format!("pub use self::m::S{i};\n")).collect();
                format!("mod m {{\n{items}}}\n{uses}")
            }),
            ("functions with nested ones", |n| {
                (0..n).map(|i| format!("fn f{i}(x: &u8) -> &str {{ fn g(y: &u8) -> &str {{ \"a\" }} \"b\" }}\n")).collect()
            }),
            ("fields of a struct", |n| {
                let fields: String = (0..n).map(|i| format!("a_{i}: bool, ")).collect();
                format!("struct S {{ {fields} }}\n")
            }),
            ("bool parameters of a function", |n| {
                let params: String = (0..n).map(|i| format!("a{i}: bool, ")).collect();
                format!("fn f({params}) {{}}\n")
            }),
        ];
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                let mut config = Config::default();
                for &lint in Lint::ALL {
                    config.set(lint, Level::Warn);
                }
                steps(|| drop(lint_source(&text, &config)))
            });
            assert!(small > 0, "{name}: nothing is counted");
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }
}
