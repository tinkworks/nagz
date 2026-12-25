use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::needless_parens_on_range_literals",
    group: Group::Style,
    gap: "code that a macro writes, such as the body of a `macro_rules!`, and in the arguments of a macro that isn't std's; a \
          `#[clippy::msrv]` on a `mod` of another file isn't applied in that file",
};
