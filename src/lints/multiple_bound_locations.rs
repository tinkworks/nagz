use super::{Declaration, Group};

pub(super) const LINT: Declaration =
    Declaration { name: "clippy::multiple_bound_locations", group: Group::Style, gap: "a function that a macro writes" };
