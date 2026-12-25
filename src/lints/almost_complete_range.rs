use super::{Declaration, Group};

pub(super) const LINT: Declaration =
    Declaration { name: "clippy::almost_complete_range", group: Group::Suspicious, gap: "a range that a macro writes" };
