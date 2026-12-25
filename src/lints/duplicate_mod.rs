use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::duplicate_mod",
    group: Group::Suspicious,
    gap: "a module that a macro writes or a symlink loads, or in another package; two loads under `cfg`s that can both be on, in a build \
          that has one off",
};
