#!/bin/bash
# Writes src/std-types.txt: the names of std's public types that no trait of std's and no derive has, from the library's source. An unused
# import of one is unused whatever the code does, where one of a trait may bring methods (src/unused_imports.rs). Run it with the pinned
# toolchain (rust-toolchain.toml), after `rustup component add rust-src`.
set -euo pipefail
export LC_ALL=C
out=${1:-src/std-types.txt}
library=$(rustc --print sysroot)/lib/rustlib/src/rust/library
# The names that a `pub` item of one of the kinds $1 has, in the crates that a program names, without what tests and platforms have.
names() {
  grep -rhoE --include='*.rs' --exclude-dir={tests,benches,sys,windows-sys,stdarch} \
    "^ *pub ((unsafe|auto|const) )*($1) [A-Z][A-Za-z0-9]*" "$library"/{core,alloc,std}/src | awk '{ print $NF }' | sort -u
}
{
  echo "# The public types of std that share their name with no trait, from scripts/std-types.sh, with $(rustc --version)."
  comm -23 <(names 'struct|enum|union|type') <({ names 'trait|macro'; } | sort -u)
} > "$out"
