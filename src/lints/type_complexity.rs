use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::type_complexity",
    group: Group::Complexity,
    gap: "a generic argument that is a constant's name counts as a type's; a lifetime left out of a path isn't counted; a type in a \
          macro's arguments isn't scored; code under a `cfg` that is off for the build is still reported",
};
