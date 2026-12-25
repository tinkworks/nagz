use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::tabs_in_doc_comments",
    group: Group::Style,
    gap: "docs under an attribute that may be a macro, or in a macro's arguments",
};
