//! The ways to write docs, and where a finding in each is.

#![doc = "Inner, by attribute: [`broken_in_inner_attribute`]."]

/// In another package's parent directory.
#[doc = include_str!("../../OUTSIDE.md")]
pub struct Outside;

#[doc = include_str!("../../OUTSIDE.md")]
pub struct OutsideAlone;

#[doc = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"))]
pub struct ByPath;

#[doc = concat!("Put together: [`broken_in_", "concat`], [`crate::Plain`].")]
pub struct Concat;

#[doc = concat!("With a file: ", include_str!("../README.md"))]
pub struct ConcatFile;

#[doc = concat!("From cargo: ", env!("CARGO_PKG_NAME"), " [`broken_after_env`]")]
pub struct FromCargo;

#[doc = "An escape: \"[`broken_after_escape`]\".\n\nAnd [`broken_after_line`]."]
pub struct Escaped;

#[doc = "A line that goes on: \
         [`broken_after_continuation`]."]
pub struct Continued;

#[doc = r#"Raw "text":
[`broken_in_raw`], é [`broken_after_accent`]."#]
pub struct Raw;

#[doc = " Indented: [`broken_indented`]."]
#[doc = "   More: [`broken_indented_more`], [`broken_indented`]."]
pub struct Indented;

#[cfg_attr(all(), doc = "By `cfg_attr`: [`broken_in_cfg_attr`].")]
#[cfg_attr(any(), doc = "Not there: [`broken_in_false_cfg_attr`].")]
#[cfg_attr(all(), doc = "One: [`broken_in_one`].", doc = "Two: [`broken_in_two`].")]
#[cfg_attr(all(), cfg_attr(doc, doc = "Nested: [`broken_in_nested_cfg_attr`]."), allow(dead_code))]
pub struct Conditional;

macro_rules! text {
    () => {
        "From a macro: [`broken_in_macro_text`]."
    };
}
#[doc = text!()]
pub struct ByMacro;

macro_rules! file {
    () => {
        include_str!("../../OUTSIDE.md")
    };
}
#[doc = file!()]
pub struct FileByMacro;

macro_rules! with_docs {
    ($(#[$meta:meta])* $name:ident, $text:expr) => {
        $(#[$meta])*
        #[doc = $text]
        #[doc = concat!("Of [`", stringify!($name), "`] and [`Gone", stringify!($name), "`].")]
        pub struct $name;
    };
}
with_docs!(
    /// From the call: [`broken_in_call`].
    /// And [`broken_in_call_too`].
    Passed,
    "As an expression: [`broken_in_expression`]."
);

/// Links over lines: [a text](
/// broken_on_next_line) and [another][broken
/// reference].
///
/// [`broken_before_attribute`]
#[allow(dead_code)]
/// After it: [`broken_after_attribute`], é [`broken_after_accent_too`].
pub struct Lines;

/// Wrong kinds and anchors are said each time, a name that isn't there once: [a1], [a2], [b1], [b2], [c1], [c2], [d1],
/// [d2].
///
/// [a1]: struct@Kind
/// [a2]: struct@Kind
/// [b1]: Kind::One#x
/// [b2]: Kind::One#x
/// [c1]: broken_twice
/// [c2]: broken_twice
/// [d1]: crate::shapes::twin
/// [d2]: crate::shapes::twin
pub enum Kind {
    /// One.
    One,
}

/// Definitions of a wrong kind that nothing uses.
///
/// [e1]: struct@Kind
/// [e2]: struct@Kind
pub struct Unused;

/// [`old`] and [`broken_in_docs`].
#[deprecated(since = "1.0.0", note = "use [`Kind`], [`broken_in_note`] or [`hush`]")]
pub fn old() {}

#[deprecated = "without docs: [`broken_in_only_note`]"]
pub fn older() {}

#[allow(dead_code)]
fn hush() {}

/// Statics: [`static@PLAIN`], [`static@CHANGES`], [`static@extern_safe`], [`static@extern_unsafe`], [`CHANGES`],
/// [`value@CHANGES`], [`const@CHANGES`].
pub struct Statics;
/// Plain.
pub static PLAIN: u8 = 0;
/// `mut`.
pub static mut CHANGES: u8 = 0;
#[allow(non_upper_case_globals)]
unsafe extern "C" {
    /// Safe.
    pub safe static extern_safe: u8;
    /// Not.
    pub static extern_unsafe: u8;
}

/// A macro.
#[macro_export]
macro_rules! three {
    () => {};
}
/// Three things: [`three`].
pub mod three {}
/// A function.
pub fn three() {}
