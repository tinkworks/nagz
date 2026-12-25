//! The families of syntax lints that nothing else has to name: `build.rs` lists `src/syntax/families/` and writes [`check`]
//! and [`may_matter`], which call the functions of those names in each file there, `x.rs` or `x/mod.rs`. Both run on
//! every node or token, so each leaves at once when the kind isn't its own.

use super::{Place, Sink};
use crate::Config;
use ra_ap_syntax::{SyntaxNode, SyntaxToken};

include!(concat!(env!("OUT_DIR"), "/families.rs"));
