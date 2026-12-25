use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::suspicious_assignment_formatting",
    group: Group::Suspicious,
    gap: "code that a macro writes, and that in a `macro_rules!`, which clippy reports where it is written",
};
