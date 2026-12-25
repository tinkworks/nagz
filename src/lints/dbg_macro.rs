use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::dbg_macro",
    group: Group::Restriction,
    gap: "a macro of that name that comes from another crate by `#[macro_use]` is taken for std's; a call of std's is missed in a \
          package where a file gives the name to a macro that others may call; in another macro's arguments, a call that the macro drops \
          or rewrites",
};
