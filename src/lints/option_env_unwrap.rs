use super::{Declaration, Group};

pub(super) const LINT: Declaration =
    Declaration { name: "clippy::option_env_unwrap", group: Group::Correctness, gap: "a call in a macro's arguments other than std's" };
