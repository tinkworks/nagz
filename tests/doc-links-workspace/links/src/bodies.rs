//! Items in bodies: rustdoc documents the impls only.
#![allow(dead_code)]

pub struct Outer;
struct Buried;
#[allow(dead_code)]
fn hush() {}

/// The constant: [`broken_on_unnamed_const`].
const _: () = {
    /// A struct there: [`broken_on_struct_in_body`].
    pub struct Inner;

    /// An impl: [`broken_on_impl_in_body`], [`Outer`], [`hush`], [`Self::method`].
    impl Outer {
        /// [`broken_on_method_in_body`]
        pub fn method(&self) {}

        /// [`broken_on_private_method_in_body`]
        fn quiet(&self) {}
    }

    /// A trait's: [`broken_on_trait_impl_in_body`].
    impl Clone for Outer {
        /// [`broken_on_trait_method_in_body`]
        fn clone(&self) -> Outer {
            Outer
        }
    }

    /// Of a type in the body: [`broken_on_impl_of_inner`].
    impl Inner {}

    /// Of one too: [`broken_on_trait_impl_of_inner`].
    impl Clone for Inner {
        /// Its items aren't documented: [`broken_on_trait_method_of_inner`].
        fn clone(&self) -> Inner {
            Inner
        }
    }

    /// With it as an argument: [`broken_on_trait_impl_from_inner`].
    impl From<Inner> for Outer {
        /// [`broken_on_trait_method_from_inner`]
        fn from(_: Inner) -> Outer {
            Outer
        }
    }

    const _: () = {
        /// Deeper: [`broken_in_deeper_body`].
        impl Drop for Outer {
            fn drop(&mut self) {}
        }
    };

    #[cfg(not(doc))]
    /// Not documented: [`broken_in_body_without_doc`].
    impl Default for Outer {
        fn default() -> Outer {
            Outer
        }
    }
};

/// Under an attribute macro.
#[derives::attribute]
pub fn attributed() {
    /// [`broken_in_attributed_body`]
    impl From<u128> for Outer {
        fn from(_: u128) -> Outer {
            Outer
        }
    }
}

/// A function.
pub fn body() {
    /// A function in it: [`broken_on_fn_in_body`].
    fn inner() {
        /// [`broken_in_fn_body`]
        impl From<u8> for Outer {
            fn from(_: u8) -> Outer {
                Outer
            }
        }
    }
}

fn private_body() {
    /// [`broken_in_private_fn_body`]
    impl From<u16> for Outer {
        fn from(_: u16) -> Outer {
            Outer
        }
    }

    /// [`broken_on_buried_in_body`]
    impl From<u16> for Buried {
        fn from(_: u16) -> Buried {
            Buried
        }
    }
}

pub enum Discriminant {
    One = {
        /// [`broken_in_discriminant`]
        impl From<u32> for Outer {
            fn from(_: u32) -> Outer {
                Outer
            }
        }
        1
    },
}

macro_rules! whole {
    ($($item:tt)*) => { $($item)* };
}

whole! {
    const _: () = {
        /// [`broken_in_body_by_macro`]
        impl From<u64> for Outer {
            fn from(_: u64) -> Outer {
                Outer
            }
        }
    };
}
