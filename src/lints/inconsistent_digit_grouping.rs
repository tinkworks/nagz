use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::inconsistent_digit_grouping",
    group: Group::Style,
    gap: "a number in a macro's arguments other than std's, or in a struct there before a `,` or a `)`",
};
