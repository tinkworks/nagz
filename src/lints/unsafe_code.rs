use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "unsafe_code",
    group: Group::RustcAllowed,
    gap: "code in a macro's arguments or that a macro expands to; an unsafe attribute in a `cfg_attr`; code under a `cfg` that is off \
          for the build, which is still reported; `global_asm!` under another name, or in a package where a file gives its name to a \
          macro that others may call",
};
