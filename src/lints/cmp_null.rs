use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::cmp_null",
    group: Group::Style,
    gap: "a name of a macro's `use` or of a glob of another crate; a `ptr::null` that a `use` renames, in the arguments of a macro; code \
          that a macro writes or in the arguments of a macro that isn't std's",
};
