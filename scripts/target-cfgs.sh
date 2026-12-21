#!/bin/bash
# Writes src/cfg-of-targets.txt: what `rustc --print cfg --target <t>` says of each target that `rustc --print
# target-list` names, one target a line, as `<target> <cfg> <cfg> ..`. `debug_assertions` is left out: it is a setting
# of the profile, the same on every target (src/cfg.rs). Run it with the pinned toolchain (rust-toolchain.toml).
set -euo pipefail
out=${1:-src/cfg-of-targets.txt}
version=$(rustc --version)
{
  echo "# rustc --print cfg --target <t> for each target of rustc --print target-list, from scripts/target-cfgs.sh"
  echo "# with $version. One target a line: its name, then its cfgs. debug_assertions is left out."
  for target in $(rustc --print target-list); do
    cfgs=$(rustc --print cfg --target "$target" | grep -vx debug_assertions | tr '\n' ' ')
    echo "$target ${cfgs% }"
  done
} > "$out"
