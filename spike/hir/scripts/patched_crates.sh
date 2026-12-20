#!/usr/bin/env bash
# Makes patched/: the published crates of patches/, their checksum checked, with our patch applied. Run it before cargo.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
crates="salsa 0.28.7 bd5148601955971930fd37496e45eb2edc0be3e2281b9d8d63eead691ce8914b
ra_ap_hir_ty 0.0.372 ba4423c0edf576869a16b17cca4919617256b268619d2d06a4975790b004c42f"
new=$(mktemp -d "$here/patched.XXXXXX")
trap 'rm -rf "$new"' EXIT
while read -r name version sum; do
  curl -sSfL --retry 3 "https://static.crates.io/crates/$name/$name-$version.crate" -o "$new/crate"
  echo "$sum  $new/crate" | shasum -a 256 -c - >/dev/null
  tar xzf "$new/crate" -C "$new"
  patch -s -p2 --fuzz=0 -d "$new/$name-$version" <"$here/patches/$name-$version.patch"
  rm "$new/crate"
done <<<"$crates"
rm -rf "$here/patched"
mv "$new" "$here/patched"
trap - EXIT
