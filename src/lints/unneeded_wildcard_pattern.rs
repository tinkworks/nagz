use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::unneeded_wildcard_pattern",
    group: Group::Complexity,
    gap: "a struct's pattern where `rest_pattern_accessible_field` is on; code that a macro writes, and that in a `macro_rules!`, which \
          clippy reports where it is written",
};
