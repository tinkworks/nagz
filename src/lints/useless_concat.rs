use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::useless_concat",
    group: Group::Complexity,
    gap: "a `concat!` in a `macro_rules!` body, and in the arguments of a macro that isn't std's",
};
