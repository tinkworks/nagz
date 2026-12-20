//! What is `#[doc(hidden)]` or private where it is written, and shown, or not, by a `use`: every kind of item, and every
//! form of `use`. Each broken link names its place.

#[allow(dead_code)]
fn hush() {}

/// Not hidden itself.
pub struct Vis;

/// Every kind of item, hidden.
pub mod kinds {
    use super::{Vis, hush};

    /// [`broken_shown_fn`], [`hush`]
    #[doc(hidden)]
    pub fn function() {}

    /// [`broken_shown_struct`], [`hush`]
    #[doc(hidden)]
    pub struct Struct {
        /// [`broken_shown_field`], [`hush`]
        pub field: u8,
        /// [`broken_shown_hidden_field`]
        #[doc(hidden)]
        pub hidden: u8,
        /// [`broken_shown_private_field`]
        #[allow(dead_code)]
        private: u8,
    }

    /// [`broken_shown_impl`]
    impl Struct {
        /// [`broken_shown_method`], [`hush`]
        pub fn method(&self) {}
        /// [`broken_shown_hidden_method`]
        #[doc(hidden)]
        pub fn hidden(&self) {}
        /// [`broken_shown_private_method`]
        #[allow(dead_code)]
        fn private(&self) {}
    }

    /// Not read, its type is hidden: [`broken_shown_trait_impl`].
    impl Clone for Struct {
        /// [`broken_shown_trait_impl_method`]
        fn clone(&self) -> Self {
            Struct { field: 0, hidden: 0, private: 0 }
        }
    }

    /// Nor with it as an argument: [`broken_shown_argument`].
    impl From<Option<Struct>> for Vis {
        /// [`broken_shown_argument_method`]
        fn from(_: Option<Struct>) -> Vis {
            Vis
        }
    }

    /// [`broken_shown_enum`]
    #[doc(hidden)]
    pub enum Enum {
        /// [`broken_shown_variant`], [`hush`]
        Unit,
        /// [`broken_shown_variant_with_fields`]
        Fields {
            /// [`broken_shown_variant_field`]
            field: u8,
        },
        /// [`broken_shown_hidden_variant`]
        #[doc(hidden)]
        Hidden,
    }

    /// [`broken_shown_trait`]
    #[doc(hidden)]
    pub trait Trait {
        /// [`broken_shown_trait_method`], [`hush`]
        fn method(&self) {}
        /// [`broken_shown_trait_type`]
        type Type;
        /// [`broken_shown_trait_const`]
        const CONST: u8 = 0;
        /// [`broken_shown_hidden_trait_method`]
        #[doc(hidden)]
        fn hidden(&self) {}
    }

    /// [`broken_shown_union`]
    #[doc(hidden)]
    pub union Union {
        /// [`broken_shown_union_field`]
        pub field: u8,
    }

    /// [`broken_shown_alias`], [`hush`]
    #[doc(hidden)]
    pub type Alias = u8;

    /// [`broken_shown_const`], [`hush`]
    #[doc(hidden)]
    pub const CONST: u8 = 0;

    /// [`broken_shown_static`], [`hush`]
    #[doc(hidden)]
    pub static STATIC: u8 = 0;

    unsafe extern "C" {
        /// [`broken_shown_extern`], [`hush`]
        #[doc(hidden)]
        pub fn external();
    }

    /// [`broken_shown_mod`], [`hush`]
    #[doc(hidden)]
    pub mod module {
        /// [`broken_shown_in_mod`]
        pub struct Inside;

        impl Inside {
            /// Only read where the module is shown: [`broken_shown_method_in_mod`].
            pub fn method(&self) {}
        }

        /// [`broken_shown_hidden_in_mod`]
        #[doc(hidden)]
        pub fn hidden() {}

        /// [`broken_shown_private_in_mod`]
        #[allow(dead_code)]
        fn private() {}
    }
}

/// [`broken_shown_macro`], [`hush`]
#[macro_export]
#[doc(hidden)]
macro_rules! shown_macro {
    () => {};
}

/// Asked for by name.
pub mod asked {
    #[doc(inline)]
    pub use super::kinds::{Alias, CONST, Enum, STATIC, Struct, Trait, Union, external, function, module};
    #[doc(inline)]
    pub use crate::shown_macro;
}

/// Asked for by another name, and so twice in the docs.
pub mod renamed {
    #[doc(inline)]
    pub use super::kinds::function as with_another_name;
    #[doc(inline)]
    pub use crate::shown_macro as macro_with_another_name;
    #[allow(dead_code)]
    fn hush() {}
    /// Before its own: [`hush`], [`broken_shown_on_use`].
    #[doc(inline)]
    pub use super::kinds::Struct as StructWithAnotherName;
}

/// Not asked for, and hidden: no page.
pub mod plain {
    pub mod written {
        /// [`broken_plain_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_plain_method`]
            pub fn method(&self) {}
        }
        /// [`broken_plain_trait_impl`]
        impl Clone for Struct {
            /// [`broken_plain_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_plain_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    pub use written::{Struct, function};
}

/// The same from a private module.
pub mod plain_private {
    mod written {
        /// [`broken_plain_private_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_plain_private_method`]
            pub fn method(&self) {}
        }
        /// [`broken_plain_private_trait_impl`]
        impl Clone for Struct {
            /// [`broken_plain_private_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_plain_private_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    pub use written::{Struct, function};
}

/// Not to be inlined.
pub mod no_inline {
    pub mod written {
        /// [`broken_no_inline_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_no_inline_method`]
            pub fn method(&self) {}
        }
        /// [`broken_no_inline_trait_impl`]
        impl Clone for Struct {
            /// [`broken_no_inline_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_no_inline_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    #[doc(no_inline)]
    pub use written::{Struct, function};
}

/// Asked for by a `use` that is hidden.
pub mod hidden_use {
    pub mod written {
        /// [`broken_hidden_use_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_hidden_use_method`]
            pub fn method(&self) {}
        }
        /// [`broken_hidden_use_trait_impl`]
        impl Clone for Struct {
            /// [`broken_hidden_use_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_hidden_use_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    #[doc(hidden, inline)]
    pub use written::{Struct, function};
}

/// Asked for from a private module.
pub mod asked_private {
    mod written {
        /// [`broken_asked_private_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_asked_private_method`]
            pub fn method(&self) {}
        }
        /// [`broken_asked_private_trait_impl`]
        impl Clone for Struct {
            /// [`broken_asked_private_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_asked_private_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    #[doc(inline)]
    pub use written::{Struct, function};
}

/// By a glob, which shows no hidden item.
pub mod glob {
    mod written {
        /// [`broken_glob_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_glob_method`]
            pub fn method(&self) {}
        }
        /// [`broken_glob_trait_impl`]
        impl Clone for Struct {
            /// [`broken_glob_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_glob_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    pub use written::*;
}

/// By a glob that asks.
pub mod asked_glob {
    mod written {
        /// [`broken_asked_glob_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_asked_glob_method`]
            pub fn method(&self) {}
        }
        /// [`broken_asked_glob_trait_impl`]
        impl Clone for Struct {
            /// [`broken_asked_glob_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_asked_glob_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    #[doc(inline)]
    pub use written::*;
}

/// In a hidden module: shown without asking.
pub mod hidden_parent {
    #[doc(hidden)]
    pub mod written {
        /// [`broken_hidden_parent_struct`]
        pub struct Struct;
        impl Struct {
            /// [`broken_hidden_parent_method`]
            pub fn method(&self) {}
        }
        /// [`broken_hidden_parent_trait_impl`]
        impl Clone for Struct {
            /// [`broken_hidden_parent_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_hidden_parent_function`]
        pub fn function() {}
    }
    pub use written::{Struct, function};
}

/// The same by a glob.
pub mod hidden_parent_glob {
    #[doc(hidden)]
    pub mod written {
        /// [`broken_hidden_parent_glob_struct`]
        pub struct Struct;
        impl Struct {
            /// [`broken_hidden_parent_glob_method`]
            pub fn method(&self) {}
        }
        /// [`broken_hidden_parent_glob_trait_impl`]
        impl Clone for Struct {
            /// [`broken_hidden_parent_glob_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_hidden_parent_glob_function`]
        pub fn function() {}
    }
    pub use written::*;
}

/// In a hidden module, and not shown.
pub mod hidden_parent_kept {
    #[doc(hidden)]
    pub mod written {
        /// [`broken_hidden_parent_kept_struct`]
        pub struct Struct;
        impl Struct {
            /// [`broken_hidden_parent_kept_method`]
            pub fn method(&self) {}
        }
        /// [`broken_hidden_parent_kept_trait_impl`]
        impl Clone for Struct {
            /// [`broken_hidden_parent_kept_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_hidden_parent_kept_function`]
        pub fn function() {}
    }
    #[doc(no_inline)]
    pub use written::{Struct, function};
}

/// In a private module: shown without asking.
pub mod private_parent {
    mod written {
        /// [`broken_private_parent_struct`]
        pub struct Struct;
        impl Struct {
            /// [`broken_private_parent_method`]
            pub fn method(&self) {}
        }
        /// [`broken_private_parent_trait_impl`]
        impl Clone for Struct {
            /// [`broken_private_parent_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_private_parent_function`]
        pub fn function() {}
    }
    pub use written::{Struct, function};
}

/// A chain that asks at its end.
pub mod chain {
    mod written {
        /// [`broken_chain_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_chain_method`]
            pub fn method(&self) {}
        }
        /// [`broken_chain_trait_impl`]
        impl Clone for Struct {
            /// [`broken_chain_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_chain_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    mod between {
        pub use super::written::{Struct, function};
    }
    #[doc(inline)]
    pub use between::{Struct, function};
}

/// One that asks at its start only.
pub mod chain_first {
    mod written {
        /// [`broken_chain_first_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_chain_first_method`]
            pub fn method(&self) {}
        }
        /// [`broken_chain_first_trait_impl`]
        impl Clone for Struct {
            /// [`broken_chain_first_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_chain_first_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    mod between {
        #[doc(inline)]
        pub use super::written::{Struct, function};
    }
    pub use between::{Struct, function};
}

/// One with a page between.
pub mod chain_public {
    mod written {
        /// [`broken_chain_public_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_chain_public_method`]
            pub fn method(&self) {}
        }
        /// [`broken_chain_public_trait_impl`]
        impl Clone for Struct {
            /// [`broken_chain_public_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_chain_public_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    pub mod between {
        #[doc(inline)]
        pub use super::written::{Struct, function};
    }
    pub use between::{Struct, function};
}

/// A glob of one that asks.
pub mod chain_glob {
    mod written {
        /// [`broken_chain_glob_struct`]
        #[doc(hidden)]
        pub struct Struct;
        impl Struct {
            /// [`broken_chain_glob_method`]
            pub fn method(&self) {}
        }
        /// [`broken_chain_glob_trait_impl`]
        impl Clone for Struct {
            /// [`broken_chain_glob_trait_impl_method`]
            fn clone(&self) -> Self {
                Struct
            }
        }
        /// [`broken_chain_glob_function`]
        #[doc(hidden)]
        pub fn function() {}
    }
    mod between {
        #[doc(inline)]
        pub use super::written::*;
    }
    pub use between::*;
}

/// Macros, where any `use` of a chain asks for all of it.
pub mod macros {
    use super::hush;

    /// [`broken_shown_macro_plain`], [`hush`]
    #[macro_export]
    #[doc(hidden)]
    macro_rules! shown_macro_plain {
        () => {};
    }
    /// [`broken_shown_macro_chain`], [`hush`]
    #[macro_export]
    #[doc(hidden)]
    macro_rules! shown_macro_chain {
        () => {};
    }
    /// [`broken_shown_macro_visible`], [`hush`]
    #[macro_export]
    macro_rules! shown_macro_visible {
        () => {};
    }

    pub use crate::shown_macro_plain as plain;
    mod between {
        #[doc(inline)]
        pub use crate::shown_macro_chain as chain;
    }
    /// rustdoc inlines it without being asked: [`hush`], [`broken_shown_macro_use`].
    pub use crate::shown_macro_visible as visible;
    pub use between::chain;
}

/// A trait without a name, which is exported too.
pub mod unnamed {
    mod written {
        /// [`broken_unnamed_trait`]
        pub trait Trait {
            /// [`broken_unnamed_trait_method`]
            fn method(&self) {}
        }
    }
    /// [`broken_unnamed_use`]
    pub use written::Trait as _;
}

/// The variants of a private enum.
pub mod variants {
    mod written {
        /// [`broken_variants_enum`]
        pub enum Enum {
            /// [`broken_variants_variant`], [`super::super::hush`]
            One,
        }
    }
    /// [`broken_variants_use`]
    pub use written::Enum::*;
}

/// What a hidden module keeps.
#[doc(hidden)]
pub mod kept {
    use super::{Vis, hush};

    /// rustdoc reads a private `use` here, when asked for private items: [`broken_kept_use`].
    #[allow(unused_imports)]
    use std::fmt::Debug;

    /// [`broken_kept_hidden_use`]
    #[doc(hidden)]
    pub use std::fmt::Write;

    #[allow(dead_code)]
    struct Private;

    /// Without what is in it: [`broken_kept_impl`], [`hush`].
    impl Clone for Private {
        /// [`broken_kept_impl_method`]
        fn clone(&self) -> Self {
            Private
        }
    }

    /// [`broken_kept_impl_for_shown`]
    impl Clone for Vis {
        /// [`broken_kept_impl_for_shown_method`]
        fn clone(&self) -> Self {
            Vis
        }
    }
}

/// Aliases in impls: rustdoc goes by the name that is written.
pub mod aliases {
    /// Shown.
    pub struct Shown;
    #[doc(hidden)]
    pub struct Hidden;
    #[doc(hidden)]
    pub type HiddenAlias = Shown;
    pub type VisibleAlias = Hidden;
    type PrivateAlias = Shown;

    /// [`broken_hidden_alias`]
    impl HiddenAlias {
        /// [`broken_hidden_alias_method`]
        pub fn one(&self) {}
    }
    /// [`broken_hidden_alias_trait`]
    impl Clone for HiddenAlias {
        /// [`broken_hidden_alias_trait_method`]
        fn clone(&self) -> Self {
            Shown
        }
    }
    /// [`broken_visible_alias`]
    impl VisibleAlias {
        /// [`broken_visible_alias_method`]
        pub fn two(&self) {}
    }
    /// [`broken_visible_alias_trait`]
    impl Clone for VisibleAlias {
        /// [`broken_visible_alias_trait_method`]
        fn clone(&self) -> Self {
            Hidden
        }
    }
    /// [`broken_private_alias_trait`]
    impl Default for PrivateAlias {
        /// [`broken_private_alias_trait_method`]
        fn default() -> Self {
            Shown
        }
    }
}

/// A method that its trait hides.
pub trait Hiding {
    /// [`broken_hiding`]
    #[doc(hidden)]
    fn hidden(&self) {}
}

impl Hiding for Vis {
    /// [`broken_hiding_impl`]
    fn hidden(&self) {}
}

/// From another crate of the workspace, whose docs are read there: hidden, with a line of the `use` only where it isn't.
pub mod elsewhere {
    #[allow(dead_code)]
    fn hush() {}
    /// [`hush`], [`broken_elsewhere_hidden`]
    #[doc(inline)]
    pub use dep::HiddenHere;
    /// [`hush`], [`broken_elsewhere_by_hidden_use`]
    pub use dep::by_hidden_use;
    /// [`hush`], [`broken_elsewhere`]
    #[doc(inline)]
    pub use dep::hidden_mod::InHidden;
}
