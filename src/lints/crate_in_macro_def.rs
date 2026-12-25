use super::{Declaration, Group};

pub(super) const LINT: Declaration =
    Declaration { name: "clippy::crate_in_macro_def", group: Group::Suspicious, gap: "a `#[macro_export]` in a `cfg_attr`" };
