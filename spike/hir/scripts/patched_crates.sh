#!/usr/bin/env bash
# Makes patched/: the published crates of patches/, their checksum checked, with our patch applied. patched/ is committed,
# so cargo works without this; run it to remake patched/ after a change to a patch or a version.
#
#   patched_crates.sh          remake patched/ from the checksummed .crate files and patches/
#   patched_crates.sh --check  make them again somewhere else and fail on any difference from patched/ (CI does)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
crates="salsa 0.28.7 bd5148601955971930fd37496e45eb2edc0be3e2281b9d8d63eead691ce8914b
ra_ap_hir_ty 0.0.372 ba4423c0edf576869a16b17cca4919617256b268619d2d06a4975790b004c42f"

# macOS has shasum, not sha256sum.
sha256() { if command -v sha256sum >/dev/null; then sha256sum -c -; else shasum -a 256 -c -; fi; }

mode=${1:-make}
case "$mode" in
  make | --check) ;;
  *)
    echo "usage: $0 [--check]" >&2
    exit 2
    ;;
esac

new=$(mktemp -d "$here/patched.XXXXXX")
trap 'rm -rf "$new"' EXIT
while read -r name version sum; do
  curl -sSfL --retry 3 "https://static.crates.io/crates/$name/$name-$version.crate" -o "$new/crate"
  echo "$sum  $new/crate" | sha256 >/dev/null
  tar xzf "$new/crate" -C "$new"
  patch -s -p2 --fuzz=0 -d "$new/$name-$version" <"$here/patches/$name-$version.patch"
  rm "$new/crate"
done <<<"$crates"

dirs=()
while read -r name version _; do dirs+=("$name-$version"); done <<<"$crates"
if [[ $mode == --check ]]; then
  failed=0
  # `-r` looks at every file and at which names exist in only one tree: a file added or deleted by hand shows too.
  for dir in "${dirs[@]}"; do diff -r "$new/$dir" "$here/patched/$dir" >&2 || failed=1; done
  # Nothing but those, the README that says what they are and the license files `ra_ap_hir_ty`'s .crate lacks.
  [[ $(find "$here/patched" -mindepth 1 -maxdepth 1 -printf '%f\n' | LC_ALL=C sort | tr '\n' ' ') == "$(printf '%s\n' README.md LICENSE-MIT-rust-analyzer LICENSE-APACHE-rust-analyzer "${dirs[@]}" | LC_ALL=C sort | tr '\n' ' ')" ]] || {
    echo "patched/ holds something other than its README.md, rust-analyzer's two license files and ${dirs[*]}" >&2
    failed=1
  }
  if ((failed)); then
    echo "patched/ is not what the published crates and patches/ make; run scripts/patched_crates.sh, and edit patches/, never patched/" >&2
    exit 1
  fi
  echo "patched/ is what the published crates and patches/ make"
  exit 0
fi
mkdir -p "$here/patched"
for dir in "${dirs[@]}"; do
  rm -rf "${here:?}/patched/$dir"
  mv "$new/$dir" "$here/patched/$dir"
done
