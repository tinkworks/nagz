use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::just_underscores_and_digits",
    group: Group::Style,
    gap: "code that a macro writes, and that in a `macro_rules!`, which clippy reports where it is written",
};
