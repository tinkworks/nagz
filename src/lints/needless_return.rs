use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::needless_return",
    group: Group::Style,
    gap: "a `return` that is the last statement of a closure or of a block whose value is unused",
};
