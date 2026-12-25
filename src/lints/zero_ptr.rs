use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::zero_ptr",
    group: Group::Style,
    gap: "code that a macro writes, such as the body of a `macro_rules!` that clippy reports where it is written, and in the arguments \
          of a macro that isn't std's",
};
