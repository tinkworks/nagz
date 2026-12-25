use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::too_many_arguments",
    group: Group::Complexity,
    gap: "an `extern` function and a trait impl's method are skipped by name, not by resolved ABI",
};
