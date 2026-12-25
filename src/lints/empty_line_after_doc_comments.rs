use super::{Declaration, Group};

pub(super) const LINT: Declaration = Declaration {
    name: "clippy::empty_line_after_doc_comments",
    group: Group::Suspicious,
    gap: "an item with an attribute that may be a macro, or in one, or with a `cfg_attr` that is on in some builds, when it would change \
          the answer",
};
