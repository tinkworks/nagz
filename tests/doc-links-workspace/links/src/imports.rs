//! The docs of `extern crate` and `use`, and the names messages have for them.

/// Public: [`broken_on_extern_crate`], [`hush`], [`crate::Plain`], [`Self::mem`].
pub extern crate core as renamed_core;

/// Its own name: [`broken_on_plain_extern_crate`], [`hush`].
pub extern crate dep;

/// Private: [`broken_on_private_extern_crate`].
#[allow(unused_extern_crates)]
extern crate std as quiet_std;

/// Hidden: [`broken_on_hidden_extern_crate`].
#[doc(hidden)]
pub extern crate alloc;

/// For all of the crate: [`broken_on_crate_extern_crate`].
#[allow(unused_extern_crates)]
pub(crate) extern crate derives;

#[allow(dead_code)]
fn hush() {}

/// Some items.
pub mod items {
    /// One.
    pub struct One;
    /// Two.
    pub struct Two;
    /// Three.
    pub mod three {
        /// Four.
        pub struct Four;
    }
}

/// One of them: [`hush`], [`broken_on_use`].
pub use items::One;

/// With another name: [`hush`], [`broken_on_renamed_use`].
pub use items::One as Uno;

/// In braces: [`hush`], [`broken_on_use_in_braces`].
pub use items::{One as Eins};

/// More of them: [`hush`], [`broken_on_nested_use`].
pub use items::{Two as Zwei, three::{self as drei, Four}};

/// From another crate: [`hush`], [`broken_on_foreign_nested_use`].
pub use std::collections::{BTreeMap, BTreeSet as Set};

/// A glob that brings in nothing new: [`hush`], [`broken_on_idle_glob`].
pub use items::three::*;

#[allow(non_snake_case)]
mod inside {
    pub struct A;
    pub struct B;
    pub struct C;
    pub struct E;
    /// Its own: [`broken_on_inlined_item`].
    pub struct F;
    pub struct G;
    /// Its own: [`broken_on_inlined_item_too`].
    pub fn H() {}
    pub mod deeper {
        pub struct D;
    }
    #[doc(hidden)]
    pub struct Hidden;
}

/// The only place of one: [`hush`], [`broken_on_inlined`].
pub use inside::A;

/// And of more: [`hush`], [`broken_on_inlined_nested`].
pub use inside::{B as Bee, C, deeper::{self as depth, D as Dee}};

/// Alone in its braces: [`hush`], [`broken_on_inlined_alone`].
///
/// - And a list: [`broken_in_list_on_inlined`]
#[rustfmt::skip]
pub use inside::{E};

#[doc = "By attribute: [`hush`], [`broken_on_nested_attribute`]."]
#[rustfmt::skip]
pub use inside::{F};

/// By reference: [one], [two], [`hush`].
///
/// [one]: broken_on_nested_reference
/// [two]: struct@hush
pub use inside::{G as Gee, H as Aitch};

/// Asked for in braces: [`hush`], [`broken_on_asked_nested`].
#[doc(inline)]
pub use items::{One as Un, three::Four as Quatre};

/// From another crate, asked for in braces: [`hush`], [`broken_on_asked_foreign_nested`].
#[doc(inline)]
pub use std::collections::{HashSet, hash_map::Entry as Slot};

/// Not asked for: [`hush`], [`broken_on_not_inlined`].
#[doc(no_inline)]
pub use inside::B;

/// Asked for: [`hush`], [`broken_on_asked`].
#[doc(inline)]
pub use items::Two as Duo;

/// Asked for from another crate: [`hush`], [`broken_on_asked_foreign`].
#[doc(inline)]
pub use std::collections::HashMap as Map;

#[allow(dead_code)]
mod globbed {
    /// Its own: [`hush`], [`broken_on_globbed`].
    pub struct Globbed;
    #[doc(hidden)]
    pub struct HiddenGlobbed;
    struct Kept;
    fn hush() {}
}

/// A glob of a private module: [`hush`], [`broken_on_inlining_glob`].
pub use globbed::*;

mod chained {
    mod first {
        /// Its own: [`broken_on_chained`], [`crate::imports::hush`].
        pub struct Chained;
    }
    /// Between: [`hush`], [`broken_in_between`].
    pub use first::Chained as Link;
    #[allow(dead_code)]
    fn hush() {}
}

/// After it: [`hush`], [`broken_after_chain`].
pub use chained::Link as Chain;

/// An item with parts: [`broken_on_parts`].
#[deprecated(note = "not this: [`hush`]")]
pub use parts::Parts as Renamed;
mod parts {
    /// Two levels
    ///   of indentation: [`broken_in_parts`].
    #[allow(dead_code, rustdoc::broken_intra_doc_links)]
    pub struct Parts {
        /// [`Self::own`]
        pub field: u8,
        /// Private.
        own: u8,
    }
}

pub mod shown {
    pub struct Shown;
    pub struct Shown2;
}
#[doc = "Not to inline, nor no_inline: [`hush`], [`broken_by_a_word`]."]
pub use shown::Shown as ByWord;
#[doc = "no_inline: [`hush`], [`broken_by_another_word`]."]
#[doc(inline)]
pub use shown::Shown2 as ByAnotherWord;

/// Hidden itself: [`hush`], [`broken_on_use_of_hidden`].
pub use inside::Hidden;

/// A module with a `use` of its own.
pub mod again {
    use super::hush;
    /// First: [`hush`].
    pub use super::inside::A as First;
}

/// A `use` of a `use`: [`hush`], [`broken_on_second_use`].
pub use again::First as Second;

/// Globs of another crate's module, whose docs rustdoc drops.
pub mod foreign_globs {
    /// [`hush`], [`broken_on_foreign_glob`]
    pub use std::collections::*;

    /// [`hush`], [`broken_on_asked_foreign_glob`]
    #[doc(inline)]
    pub use std::rc::*;

    /// [`hush`], [`broken_on_nested_foreign_glob`]
    pub use std::{cell::*, fmt::*};

    /// Not these: [`hush`], [`broken_on_foreign_glob_not_inlined`].
    #[doc(no_inline)]
    pub use std::hash::*;

    /// [`hush`], [`broken_on_foreign_enum_glob`]
    pub use std::cmp::Ordering::*;

    /// [`hush`], [`broken_on_foreign_glob_and_item`]
    pub use std::{any::*, time::Duration};

    #[allow(dead_code)]
    fn hush() {}
}
