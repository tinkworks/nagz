use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::needless_range_loop",
    group: Group::Style,
    gap: "the indexed container is assumed to have `.iter()`, which clippy checks by type; a method call that changes it isn't seen; a \
          loop is left alone when a macro in it that isn't std's names its variable or the container, or when its variable's name is \
          bound again in it; a macro with the name of one of std's is taken for std's when another crate gives it by `#[macro_use]`, and \
          isn't when a file of the package gives the name to one that others may call",
};
