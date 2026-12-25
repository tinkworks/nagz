#!/usr/bin/env bash
# cargo fmt, on every file: rustfmt follows `mod` lines, and the modules that build.rs lists have none.
#   scripts/fmt.sh [--check]
set -euo pipefail
cd "$(dirname "$0")/.."
listed=()
while IFS= read -r file; do listed+=("$file"); done < <(find src/lints src/syntax/families -name '*.rs' | sort)
cargo fmt "$@" -- "${listed[@]}"
