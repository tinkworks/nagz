use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::possible_missing_comma",
    group: Group::Correctness,
    gap: "an array in a macro's arguments other than `vec!`'s",
};
