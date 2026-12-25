use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::default_instead_of_iter_empty",
    group: Group::Style,
    gap: "`Empty` from a macro's `use` or from a glob of another crate; code that a macro writes or in the arguments of a macro that \
          isn't std's",
};
