use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::manual_c_str_literals",
    group: Group::Complexity,
    gap: "an `edition` that a `[lib]` or a `[[bin]]` sets of its own isn't read; a `#[clippy::msrv]` on a `mod` of another file isn't \
          applied in that file; `CStr` from a macro's `use` or from a glob of another crate; code that a macro writes or in the \
          arguments of a macro that isn't std's",
};
