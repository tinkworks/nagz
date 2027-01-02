//! The syntax tier of a clippy replacement: lints that need a parse and nothing else, run on
//! rust-analyzer's parser, with a cache keyed by a file's bytes (docs/nagz.md).
//!
//! A prototype. It answers what real clippy answers for the lints in [`Lint`] when the answer
//! needs no types, and says where it can't: [`Lint::gap`] names what each lint gets wrong without
//! them. Findings print in clippy's shape (`warning: ... --> file:line:col`) with the lint's name.

mod builds;
mod cache;
mod cache_file;
mod cargo_lints;
mod cargo_metadata;
mod cfg;
mod change;
mod check_cfg;
mod complexity;
mod conf;
mod config;
mod crate_lints;
mod dependents;
mod deprecated;
pub mod diagnostic;
#[cfg(feature = "types")]
pub mod doclinks;
mod duplicate_mod;
#[cfg(test)]
mod engines;
mod expansion;
mod exported_items;
mod files;
mod fix;
mod gaps;
mod gated;
mod generated;
pub mod git;
#[cfg(test)]
mod growth;
mod hidden;
mod idle;
mod included_files;
mod item_names;
mod item_options;
mod krate;
mod levels;
mod library_macros;
mod lints;
mod macros;
mod main_recursion;
mod manifest;
mod maybe_std;
mod metavars;
mod modtree;
mod module_files;
mod module_paths;
mod names;
mod needed;
mod needless;
mod nesting;
mod old_names;
mod order_options;
mod outline;
mod outside;
mod preview;
mod printing;
mod private_items;
mod proven;
mod reexports;
mod returns;
mod rustflags;
mod safety_doc;
mod scripts;
mod setters;
mod shared_macros;
mod signatures;
mod source;
#[cfg(test)]
mod speed;
mod std_names;
mod suggest;
mod syntax;
mod targets;
mod texts;
mod tokens;
pub mod toolchain;
mod trail;
mod tree;
#[cfg(feature = "types")]
pub mod types;
mod units;
mod unused_imports;
mod work;

pub use cache::{Cache, Limits};
pub use cache_file::CacheFile;
pub use change::{Added, Change, Located, items_at, lint_change, lint_located, subtract};
pub use conf::{CONF_DIR, Outside, conf_dir};
pub use config::{Config, Level};
pub use files::{Dir, Files, Listing, Memory};
pub use fix::{Fixes, Found, fix, fix_tree};
pub use lints::Lint;
pub use modtree::plain::{Inherited, ModDecl, Scoped, Scopes, Summary, summarize};
pub use preview::{Checked, NotChecked, State};
pub use rustflags::{Rustflags, from_env as rustflags_from_env, read as read_rustflags};
pub use source::{Finding, lint_source, lint_source_in, lint_source_with};
pub use suggest::{Applicability, Edit, Suggestion};
pub use syntax::arguments::StdNames;
pub use tree::{Configuration, Report, Skip, configurations, lint_builds, lint_files, lint_tree};
pub use units::Build;
