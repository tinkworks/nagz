use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::unwrap_used",
    group: Group::Restriction,
    gap: "an `unwrap` or `unwrap_err` that isn't Option's or Result's, which clippy ignores and this flags; in a macro's arguments, a \
          call that the macro drops, rewrites or makes part of a constant; code under a `cfg` that is off for the build is still \
          reported",
};
