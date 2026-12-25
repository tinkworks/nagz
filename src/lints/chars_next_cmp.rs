use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::chars_next_cmp",
    group: Group::Style,
    gap: "`s.chars().next() == Some(c)` (and `last()` and `next_back()`) for any receiver but a string literal, which clippy takes for a \
          `str` by its type; code that a macro writes or in the arguments of a macro that isn't std's",
};
