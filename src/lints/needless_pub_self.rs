use super::{Declaration, Group};

pub(super) const LINT: Declaration =
    Declaration { name: "clippy::needless_pub_self", group: Group::Style, gap: "an item in a macro's arguments" };
