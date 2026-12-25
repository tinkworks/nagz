use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::println_empty_string",
    group: Group::Style,
    gap: "a call in a `macro_rules!` body or in the arguments of a macro that isn't std's; a format string that another macro writes \
          (`concat!`) is left alone, as clippy does",
};
