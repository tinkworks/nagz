//! Lint levels.

/// [`broken_allowed`]
#[allow(rustdoc::broken_intra_doc_links)]
pub struct Allowed;

/// [`broken_warned`], [`crate::private`]
#[warn(rustdoc::broken_intra_doc_links)]
#[deny(rustdoc::private_intra_doc_links)]
pub struct Warned;

/// [`broken_when_documented`]
#[cfg_attr(doc, allow(rustdoc::broken_intra_doc_links))]
pub struct AllowedInDocs;

/// [`broken_expected`]
#[expect(rustdoc::broken_intra_doc_links, reason = "to see it isn't reported")]
pub struct Expected;

#[allow(rustdoc::all)]
pub mod quiet {
    //! [`broken_quiet`]

    /// [`broken_quiet`]
    pub struct Quiet;

    /// [`broken_loud`]
    #[deny(rustdoc::broken_intra_doc_links)]
    pub struct Loud;
}

pub mod warnings {
    #![deny(warnings)]

    /// [`crate::private`]
    pub struct Raised;
}
