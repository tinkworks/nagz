//! A dependency. [`hidden_mod`] and [`nothing_here`].

mod private_mod {
    /// Re-exported from a private module: [`Unexported`].
    pub struct Shown;

    pub fn shown_fn() {}

    /// Stays in: [`broken_unseen`].
    pub struct Unexported;
}

/// The docs of a re-export: [`private_mod`], [`broken_on_use`].
pub use private_mod::Shown;

#[doc(hidden)]
pub mod hidden_mod {
    //! Still read: [`broken_in_hidden_module`].

    /// Read too: [`broken_item_in_hidden_module`].
    pub struct InHidden;

    impl InHidden {
        /// Not read, its type has no page: [`broken_method_in_hidden_module`].
        pub fn method(&self) {}
    }

    /// Re-exported where it shows: [`broken_shown_from_hidden`].
    pub struct Surfaced;

    impl Surfaced {
        /// [`broken_surfaced_method`]
        pub fn method(&self) {}
    }
}

pub use hidden_mod::Surfaced;

use std::collections::BTreeMap;

/// Uses [`BTreeMap`].
pub fn map() -> BTreeMap<u8, u8> {
    BTreeMap::new()
}

/// Only with the feature: [`broken_behind_feature`].
#[cfg(feature = "testing")]
pub mod testing {
    /// A fake.
    pub struct Fake;
}

/// Only in the docs: [`broken_cfg_doc`].
#[cfg(doc)]
pub struct Guide;

/// Never in the docs: [`broken_not_doc`].
#[cfg(not(doc))]
pub struct NoGuide;

/// Writes a struct.
#[macro_export]
macro_rules! make {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        pub struct $name;
    };
}

/// With `debug_assertions`: [`broken_in_debug_dep`].
#[cfg(debug_assertions)]
pub struct Debug;

/// Without: [`broken_in_release_dep`].
#[cfg(not(debug_assertions))]
pub struct Release;

/// For another crate to show, which doesn't read this: [`broken_hidden_here`].
#[doc(hidden)]
pub struct HiddenHere;

#[doc(hidden)]
pub use private_mod::shown_fn as by_hidden_use;

/// Shown by a `use` in this crate: [`broken_hidden_shown_here`].
#[doc(hidden)]
pub fn hidden_here() {}

/// Shows one.
pub mod shows {
    #[doc(inline)]
    pub use super::hidden_here;
}
