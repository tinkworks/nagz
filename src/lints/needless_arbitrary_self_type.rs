use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::needless_arbitrary_self_type",
    group: Group::Complexity,
    gap: "a method that a macro writes or an attribute macro rewrites",
};
