use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::nonstandard_macro_braces",
    group: Group::Style,
    gap: "a call in the body of a `macro`, and one that another macro writes",
};
