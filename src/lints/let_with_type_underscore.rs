use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::let_with_type_underscore",
    group: Group::Complexity,
    gap: "code that a macro writes, and that in a `macro_rules!`, which clippy reports where it is written",
};
