//! A proc macro crate. [`Marker`], [`attribute`], [`expand`], [`helper`].

use proc_macro::TokenStream;

/// Derives nothing. [`broken_in_derive`]
#[proc_macro_derive(Marker)]
pub fn marker(_: TokenStream) -> TokenStream {
    TokenStream::new()
}

/// Gives back the item. [`broken_in_attribute`]
#[proc_macro_attribute]
pub fn attribute(_: TokenStream, item: TokenStream) -> TokenStream {
    item
}

/// Writes a struct with docs. [`helper`]
#[proc_macro]
pub fn expand(_: TokenStream) -> TokenStream {
    helper();
    "/// Written by a macro.\npub struct Expanded;".parse().unwrap()
}

fn helper() {}
