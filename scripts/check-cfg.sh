#!/bin/bash
# Writes src/check-cfg-of-rustc.txt: the names that rustc knows in a `cfg` by itself, each with the values that it may have, as
# `rustc --print check-cfg` says them (src/check_cfg.rs). The flag is one of a nightly compiler, which RUSTC_BOOTSTRAP allows here, and rustc
# prints nothing without a `--check-cfg`. Run it with the pinned toolchain (rust-toolchain.toml).
set -euo pipefail
out=${1:-src/check-cfg-of-rustc.txt}
names=$(RUSTC_BOOTSTRAP=1 rustc -Zunstable-options --print=check-cfg --check-cfg='cfg()' - </dev/null)
{
  echo "# rustc --print check-cfg, from scripts/check-cfg.sh, with $(rustc --version)."
  echo "$names"
} > "$out"
