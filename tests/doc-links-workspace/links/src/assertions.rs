//! `debug_assertions`, which rustdoc has on. Here: [`debug`], [`release`], [`dep::Debug`], [`dep::Release`].

/// Documented: [`broken_in_debug`].
#[cfg(debug_assertions)]
pub fn debug() {}

/// Not documented: [`broken_in_release`].
#[cfg(not(debug_assertions))]
pub fn release() {}
