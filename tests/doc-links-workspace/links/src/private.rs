//! A private module: [`broken_in_private_module`], [`crate::Plain`].

/// [`broken_in_private_item`]
pub struct Buried;

/// Public by a re-export elsewhere: [`Buried`].
pub struct Surfaced;

pub fn unexported() {}
