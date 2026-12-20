//! Disambiguators, suffixes, generics, ambiguity, primitives, traits, macros, privacy.

pub use crate::private::Surfaced;

/// A function and a module have this name.
pub mod twin {}
/// [`twin`] is two things, [`twin()`], [`mod@twin`], [`fn@twin`], [`struct@twin`], [`value@twin`], [`type@twin`] one.
pub fn twin() {}

/// The module isn't public, so only the function can be meant: [`half`].
pub fn half() {}
mod half {}

/// Neither is public: [`neither`].
pub struct Neither;
fn neither() {}
mod neither {}

/// [`Choice::One`], [`Choice::Two`], [`Choice::Three::inner`], [`Choice::Three::missing`], [`Choice::Four`],
/// [`variant@Choice::One`], [`enum@Choice`], [`struct@Choice`], [`Choice::Two()`], [`Self::One`].
pub enum Choice {
    /// [`Self::Two`], [`broken_in_variant`]
    One,
    /// A tuple: [`Choice`].
    Two(u8),
    /// With fields.
    Three {
        /// [`Self::One`], [`broken_in_variant_field`]
        inner: u8,
    },
}

/// Generics: [`Wrapper<T>`], [`Wrapper<T>::get`], [`Wrapper<`], [`Wrapper<>`], [`<Wrapper as Clone>::clone`],
/// [`Option<Vec<u8>>::map`], [Wrapper<T>], [`Wrapper::<u8>::get`].
pub struct Wrapper<T>(pub T);

impl<T> Wrapper<T> {
    /// A method: [`get`], [`Wrapper::get`], [`Wrapper::get()`], [`method@Wrapper::get`], [`const@Wrapper::get`].
    pub fn get(&self) -> &T {
        &self.0
    }
}

/// A tuple struct by its constructor: [`Wrapper()`], [`value@Wrapper`], [`Wrapper::0`].
pub struct Tuple;

/// Primitives: [`u8`], [`str::len`], [`u8::MAX`], [`u8::missing`], [`str::missing`], [`prim@str`], [`prim@missing`],
/// [`slice`], [`slice::len`], [`slice::missing`], [`array`], [`never`], [`!`], [`struct@u8`], [`bool::then`], [`char`],
/// [`pointer`], [`true`], [`f64::from`], [`u8::into`], [`tuple`], [`unit`], [`fn`].
pub struct Primitives;

/// A module with a primitive's name.
pub mod reference {}
/// [`reference`] is both, [`mod@reference`] and [`prim@reference`] aren't.
pub struct Shadowed;

/// A trait: [`Shape::area`], [`Shape::Unit`], [`Shape::SIDES`], [`Self::area`], [`Shape::missing`], [`Square::area`],
/// [`Square::Unit`], [`Square::describe`], [`trait@Shape`], [`Shape::Unit::x`].
pub trait Shape {
    /// [`Self::Unit`], [`Self::missing`]
    type Unit;
    /// [`Self`]
    const SIDES: u8;
    /// [`Self::SIDES`], [`broken_in_trait`]
    fn area(&self) -> Self::Unit;
    /// Provided.
    fn describe(&self) {}
}

/// Implements [`Shape`].
pub struct Square;

impl Shape for Square {
    /// [`Self::Unit`]
    type Unit = u8;
    const SIDES: u8 = 4;
    fn area(&self) -> u8 {
        0
    }
}

/// Every type: [`Square::blanket`].
pub trait Blanket {
    /// A method.
    fn blanket(&self) {}
}

impl<T> Blanket for T {}

/// Macros: [`local!`], [`local`], [`macro@local`], [`exported!`], [`crate::exported`], [`println!`], [`vec![]`],
/// [`missing!`], [`Clone`], [`derive@Clone`], [`Debug`], [`dep::make!`], [`local()`], [`derive@local`].
pub struct Macros;

/// Not exported: [`broken_in_local_macro`].
macro_rules! local {
    () => {};
}
local!();

/// Below the macros: [`local!`], [`exported!`].
pub struct Below;

/// Exported: [`broken_in_exported_macro`], [`Macros`].
#[macro_export]
macro_rules! exported {
    () => {};
}

/// Private: [`crate::private`], [`crate::private::Buried`], [`crate::private::unexported`], [`Surfaced`],
/// [`crate::private::Surfaced`], [`hush`], [hush], [link](hush), [`Restricted`].
pub struct Privacy;
fn hush() {}
pub(crate) struct Restricted;

/// A private item may link to one: [`hush`], [`broken_in_private_fn`].
#[allow(dead_code)]
fn quiet() {
    hush();
    neither();
    let _ = Restricted;
}

/// Another crate: [`dep::Shown`], [`dep::missing`], [`dep::private_mod`], [`dep::private_mod::Unexported`],
/// [`dep::private_mod::Shown`], [`dep::BTreeMap`], [`dep::testing::Fake`], [`tool::public_fn`], [`tool`],
/// [`derives::Marker`], [`::dep::Shown`], [`dep::hidden_mod::InHidden`].
pub struct Foreign;

/// Fragments: [`Square#examples`], [`Square::area#x`], [`Square#a#b`], [anchor](#here).
pub struct Fragments;

/// Two lines: [`broken
/// over_lines`], [a text
/// over lines](broken_after_lines).
///
/// * a list with [`broken_in_list`]
///
/// | table |
/// |---|
/// | [`broken_in_table`] |
pub struct Lines;

/** A block comment: [`broken_in_block`].
 *
 * And [`broken_in_block_too`].
 */
pub struct Block;

#[doc = "An attribute: [`broken_in_attribute`]."]
#[doc = "And another: [`broken_in_attribute_too`]."]
pub struct Attribute;

/// A comment: [`broken_mixed`].
#[doc = "And an attribute: [`broken_mixed_attribute`], [`broken_mixed`]."]
pub struct Mixed;

macro_rules! documented {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        pub struct $name;

        impl $name {
            /// From the macro: [`broken_from_macro`], [`Square`].
            pub fn from_macro(&self) {}
        }
    };
}

documented! {
    /// From the call: [`broken_from_call`].
    Called
}

dep::make! {
    /// To another crate's macro: [`broken_to_foreign_macro`].
    Made
}

/// An attribute macro's item: [`broken_under_attribute`].
#[derives::attribute]
#[derive(derives::Marker)]
pub struct Attributed;

/// Unknown: [`thing@Square`], [`struct@Square()`], [`Square::`], [`::Square`], [`Self`], [`super::Plain`], [`crate`].
pub struct Unknown;

/// A union: [`Bits::whole`], [`union@Bits`], [`broken_on_union`].
pub union Bits {
    /// [`Bits`]
    pub whole: u32,
}

/// A static: [`COUNT`], [`static@COUNT`], [`const@COUNT`], [`broken_on_static`].
pub static COUNT: u8 = 0;

unsafe extern "C" {
    /// [`broken_in_extern_block`]
    pub safe fn abs(x: i32) -> i32;
}
