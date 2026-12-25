use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::mistyped_literal_suffixes",
    group: Group::Correctness,
    gap: "a number in a macro's arguments other than std's, or in a struct there before a `,` or a `)`",
};
