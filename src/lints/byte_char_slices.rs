use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::byte_char_slices",
    group: Group::Style,
    gap: "in another macro's arguments, what the macro makes of the array is guessed: one before a `=>` that no `match` explains is \
          taken for a pattern, any other for an expression, and only well-known macros are known to borrow it",
};
