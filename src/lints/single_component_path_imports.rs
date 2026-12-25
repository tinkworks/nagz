use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::single_component_path_imports",
    group: Group::Style,
    gap: "a `self::name` in a macro's tokens counts as a use of the import",
};
