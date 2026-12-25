use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::needless_bool",
    group: Group::Complexity,
    gap: "an `Ok(true)` guard takes any capitalized call for a tuple constructor, which clippy resolves",
};
