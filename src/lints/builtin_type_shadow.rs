use super::{Declaration, Group};

pub(super) const LINT: Declaration =
    Declaration { name: "clippy::builtin_type_shadow", group: Group::Style, gap: "an item that a macro writes" };
