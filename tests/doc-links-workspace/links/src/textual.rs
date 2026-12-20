//! Links to the crate's own macros, which are in scope below them, and in the whole crate once exported or imported.
//! Here: [`first!`], [`exported!`].

/// In a module of its own: the first link to the macro is below it.
pub mod below {
    macro_rules! early {
        () => {};
    }
    early!();

    /// Found, and private: [`early!`], [`early`], [`macro@early`], [`early()`], [`fn@early`], [`self::early`].
    pub fn uses() {}

    /// From a private item: [`early!`], [`self::early!`].
    #[allow(dead_code)]
    fn quiet() {}

    /// Two that are the same: [`early!`][a], [`early!`][b].
    ///
    /// [a]: early!
    /// [b]: early!
    pub struct Defined;

    /// In the scope of the module around it: [`early!`], [`late!`].
    pub mod child {
        //! [`early!`], [`late!`]

        /// [`early!`], [`late!`]
        pub struct Deep;
    }

    /// Not yet: [`late!`].
    pub struct Above;

    macro_rules! late {
        () => {};
    }
    late!();

    /// Not now either: [`late!`].
    pub struct Below;

    /// There now: [`late!`].
    pub mod after {
        /// [`late!`]
        pub struct Deep;
    }
}

/// The first link is in a private item, which only the pass with private items reads.
pub mod hidden_first {
    /// [`turn!`]
    #[allow(dead_code)]
    struct Quiet;

    macro_rules! turn {
        () => {};
    }
    turn!();

    /// [`turn!`]
    pub struct Shown;
}

/// The first one is the text of a link to something else: [`worded!`](crate::Plain).
pub mod by_text {
    /// [`worded!`](crate::Plain)
    pub struct Text;

    macro_rules! worded {
        () => {};
    }
    worded!();

    /// [`worded!`]
    pub struct Link;
}

/// Not `#[macro_use]`: [`kept!`].
pub mod keeps {
    macro_rules! kept {
        () => {};
    }
    kept!();
}

/// Gives its macros on: [`given!`].
#[macro_use]
pub mod gives {
    macro_rules! given {
        () => {};
    }
    given!();

    pub mod keeps {
        macro_rules! not_given {
            () => {};
        }
        not_given!();
    }
}

/// [`given!`], [`kept!`], [`not_given!`], [`first!`]
pub struct AfterModules;

/// Below the module that gives them.
pub mod takes {
    /// [`given!`], [`kept!`], [`not_given!`]
    pub struct Taken;
}

macro_rules! first {
    () => {};
}
first!();

/// With a name the standard library has too: [`vec!`], [`matches!`].
pub mod shadows {
    /// Above, so the standard one: [`vec!`].
    pub struct Above;

    #[allow(unused_macros)]
    macro_rules! vec {
        () => {};
    }

    macro_rules! matches {
        () => {};
    }
    matches!();

    /// [`vec!`], [`matches!`]
    pub struct Below;
}

/// With a path, by a `use`.
pub mod imported {
    /// Above: [`with_path!`], [`renamed!`].
    pub struct Above;

    macro_rules! with_path {
        () => {};
    }
    #[allow(unused_imports)]
    pub(crate) use with_path;
    #[allow(unused_imports)]
    pub(crate) use with_path as renamed;

    /// Below: [`with_path!`], [`renamed!`], [`self::with_path!`].
    pub struct Below;
}

/// Defined twice: the one above counts.
pub mod twice {
    macro_rules! again {
        () => {};
    }
    again!();
    /// [`again!`]
    pub struct Between;
    #[allow(unused_macros)]
    macro_rules! again {
        (1) => {};
    }
}

macro_rules! writes {
    ($name:ident) => {
        macro_rules! written {
            () => {};
        }
        written!();
        /// From a macro: [`written!`], [`first!`].
        pub struct $name;
    };
}

/// A macro written by a macro.
pub mod by_macro {
    writes!(Wrote);
}
