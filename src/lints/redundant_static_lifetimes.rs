use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::redundant_static_lifetimes",
    group: Group::Style,
    gap: "a constant in the arguments of `thread_local!` and the like; `rust-version` in Cargo.toml before 1.17",
};
