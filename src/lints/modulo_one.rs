use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::modulo_one",
    group: Group::Correctness,
    gap: "a constant that is 1 or -1 and isn't a literal (`2 - 1`, `!0`, a named constant), which clippy evaluates with its type; code \
          that a macro writes or in the arguments of a macro that isn't std's",
};
