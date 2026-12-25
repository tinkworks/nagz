use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::explicit_write",
    group: Group::Complexity,
    gap: "`stdout` or `stderr` from a macro's `use` or from a glob of another crate; a `format_args!` inside another expression before \
          `write_fmt`; code that a macro writes or in the arguments of a macro that isn't std's",
};
