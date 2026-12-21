//! Every shape of link, right and wrong.
//!
//! Right: [`Plain`], [Plain], [the struct](Plain), [by reference][plain], [collapsed][], [`crate::shapes`], [`self`],
//! [`Vec<u8>`], [`std::collections::HashMap::insert`], [`Generated`], [`Expanded`], [`FromBuild`].
//! Wrong: [`Missing`], [text](Missing), [a](crate::Missing::x), [by reference][missing], [`Plain::missing`].
//! Not links: [missing words], [a.b], [site](https://example.com/Missing), `[Missing]`, [!NOTE].
//!
//! [plain]: Plain
//! [collapsed]: Plain
//! [missing]: Missing
//! [unused]: AlsoMissing
//! [unused twice]: AlsoMissing
//! [elsewhere]: https://example.com

pub mod assertions;
pub mod bodies;
pub mod externs;
pub mod levels;
/// Outer docs of a file module: [`Plain`], [`broken_outer`].
pub mod outlined;
/// Only outer docs: [`Plain`], [`Inside`], [`broken_outer_only`].
pub mod outer_only;
pub mod shapes;
pub mod shown;
mod private;
pub mod imports;
pub mod textual;
pub mod written;

include!(concat!(env!("OUT_DIR"), "/generated.rs"));

derives::expand!();

/// Its `cfg` comes from the build script. [`broken_from_build`]
#[cfg(built)]
pub struct FromBuild;

#[doc = include_str!("../README.md")]
pub struct Readme;

/// A struct. [`Plain::field`], [`Plain::secret`], [`Plain::method`], [`Plain::secret_method`], [`Self::method`],
/// [`Self::nothing`], [`field@Plain::field`], [`Plain::clone`], [`Plain::into`], [`Plain::to_string`].
#[derive(Clone)]
pub struct Plain {
    /// [`Self::method`], [`Self::broken_in_field`]
    pub field: u8,
    /// [`broken_in_private_field`]
    secret: u8,
}

impl Plain {
    /// [`Self::secret_method`], [`Self::field`], [`broken_in_method`].
    pub fn method(&self) -> u8 {
        self.secret_method()
    }

    /// Private: [`broken_in_private_method`].
    fn secret_method(&self) -> u8 {
        self.secret
    }
}

/// An impl's own docs. [`broken_on_impl`]
impl Plain {
    /// A constant.
    pub const LIMIT: u8 = 1;
}

/// Only private items in here. [`broken_on_private_impl`]
impl Plain {
    #[allow(dead_code)]
    fn other(&self) {}
}

trait Secret {
    /// [`broken_in_private_trait`]
    fn secret_trait_method(&self);
}

/// Of a private trait. [`broken_on_private_trait_impl`]
impl Secret for Plain {
    /// [`broken_in_private_trait_impl`]
    fn secret_trait_method(&self) {}
}

struct Hush;

/// With a private type as an argument. [`broken_from_hush`]
impl From<Hush> for Plain {
    /// [`broken_from_hush_method`]
    fn from(_: Hush) -> Plain {
        Plain { field: 0, secret: 0 }
    }
}

impl std::fmt::Display for Plain {
    /// [`Plain`], [`broken_in_trait_impl`]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.secret_trait_method();
        f.write_str("plain")
    }
}

/// An alias, and what it stands for: [`Alias::method`], [`Alias::field`], [`Alias::nothing`].
pub type Alias = Plain;

/// Items in a body aren't documented.
pub fn body() {
    /// [`broken_in_body`]
    #[allow(dead_code)]
    struct Local;
}

/// [`broken_hidden`]
#[doc(hidden)]
pub struct HiddenStruct {
    /// [`broken_hidden_field`]
    pub field: u8,
}

impl HiddenStruct {
    /// [`broken_hidden_method`]
    pub fn method(&self) {}
}

/// The docs of another crate's item here: [`Plain`], [`broken_on_foreign_use`], [`private`].
pub use dep::Shown as Renamed;

/// Inlined: [`broken_on_inlined_use`].
#[doc(inline)]
pub use dep::map;

/// A glob's docs: [`broken_on_glob`].
pub use outlined::*;

/// A private `use`: [`broken_on_private_use`].
#[allow(unused_imports)]
use dep::Surfaced;

/// Hidden: [`broken_on_hidden_use`].
#[doc(hidden)]
pub use dep::make;

/// Not documented at all.
const _: () = {
    let _ = Hush;
};
