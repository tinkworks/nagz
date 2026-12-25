use super::{Declaration, Group};

pub(super) const LINT: Declaration =
    Declaration { name: "clippy::unsafe_removed_from_name", group: Group::Style, gap: "an import that a macro writes" };
