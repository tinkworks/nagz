use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::missing_safety_doc",
    group: Group::Style,
    gap: "an item a macro writes, or an `impl` of a type a macro writes; docs under a `cfg_attr` or from another macro than \
          `include_str!` and `concat!` count as having the section; an item under a `cfg` that is off for the build, or in a target \
          whose features are; a name that two globs of a module give, which clippy takes from the first; a name that an import this \
          can't follow may have hides a glob's; with `--base`, a change to an included file alone",
};
