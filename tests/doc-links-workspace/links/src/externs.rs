//! `extern` blocks, whose docs rustdoc gives to each item in them. In the public pass it crashes on a link there, unless other
//! docs in the module have the same one: [`Good`], [`hush`], [`broken_on_extern_block`], [`broken_on_extern_note`].

pub struct Good;
#[allow(dead_code)]
fn hush() {}

/// The block: [`Good`], [`hush`], [`broken_on_extern_block`], [`Good#a#b`].
#[deprecated(note = "for: [`broken_on_extern_note`]")]
unsafe extern "C" {
    /// Its own: [`Good`], [`broken_on_extern_fn`].
    pub fn one();
    pub static TWO: u8;
    #[allow(rustdoc::broken_intra_doc_links)]
    pub fn quiet();
    #[doc(hidden)]
    pub fn hidden();
    #[allow(dead_code)]
    fn private();
}

/// Only private items: [`broken_on_private_extern_block`].
#[allow(dead_code)]
unsafe extern "C" {
    fn nobody();
}

/// Hidden: [`broken_on_hidden_extern_block`].
#[doc(hidden)]
unsafe extern "C" {
    pub fn unseen();
}

/// No item: [`broken_on_empty_extern_block`].
unsafe extern "C" {}
