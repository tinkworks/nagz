use super::{Declaration, Group};

pub(super) const LINT: Declaration =
    Declaration { name: "clippy::redundant_field_names", group: Group::Style, gap: "a struct in a macro's arguments" };
