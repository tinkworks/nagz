use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::mixed_case_hex_literals",
    group: Group::Style,
    gap: "a number in a macro's arguments other than std's, or in a struct there before a `,` or a `)`",
};
