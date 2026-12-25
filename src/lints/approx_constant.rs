use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::approx_constant",
    group: Group::Correctness,
    gap: "a literal that a macro writes or that is in the arguments of a macro that isn't std's; a `#[clippy::msrv]` on a `mod` of \
          another file isn't applied in that file",
};
