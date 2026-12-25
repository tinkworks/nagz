use super::{Declaration, Group};

pub(super) const LINT: Declaration =
    Declaration { name: "clippy::octal_escapes", group: Group::Suspicious, gap: "a string in a macro's arguments other than std's" };
