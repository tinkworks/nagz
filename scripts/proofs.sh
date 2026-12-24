#!/usr/bin/env bash
# Translates src/levels.rs to Lean with Aeneas, has Lean check proofs/levels/Proofs.lean against that, and compares it with
# proofs/levels/Levels.lean. By hand: CI only checks that the code, its translation and the proofs are the ones that went
# through this script (the tests `the_translation_is_of_this_code` and `the_proofs_are_the_ones_that_lean_checked`).
#
#   scripts/proofs.sh check     fails when a proof does, or when the committed translation is not that of the code
#   scripts/proofs.sh update    writes the translation and the hashes, unless a proof fails
#
# The Aeneas release, the one tinkworks/mek pins, is downloaded to target/tools/ (158 MB on macOS) and its SHA-256 checked
# (proofs/aeneas.sha256) before anything in it runs; or AENEAS_DIR is one unpacked. Its Charon needs the nightly in its
# rust-toolchain, which rustup may install. Lean comes through elan (https://github.com/leanprover/elan), at the version that the
# release names, and the part of Mathlib that Aeneas imports as Mathlib's own built files (1.7 GB unpacked, in the release).
set -euo pipefail
cd "$(dirname "$0")/.."
mode=${1:-}
[[ "$mode" == check || "$mode" == update ]] || { sed -n '2,14s/^# \{0,1\}//p' "$0" >&2; exit 2; }

sum() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi | cut -d' ' -f1; }

command -v lake >/dev/null || { echo "proofs: lake isn't on the PATH: install elan (https://github.com/leanprover/elan)" >&2; exit 2; }

# Cargo writes this tag, by which backup tools know a cache, only when it makes `target` itself.
mkdir -p target
[[ -e target/CACHEDIR.TAG ]] || echo "Signature: 8a477f597d28d172789f06886806bc55" >target/CACHEDIR.TAG

dir=${AENEAS_DIR:-}
if [[ -z "$dir" ]]; then
  version=nightly-2026.12.17-ab0f217
  case "$(uname -s) $(uname -m)" in
    "Linux x86_64") platform=linux-x86_64 ;;
    "Linux aarch64") platform=linux-aarch64 ;;
    "Darwin arm64") platform=macos-aarch64 ;;
    *) echo "proofs: no Aeneas release for $(uname -sm)" >&2; exit 2 ;;
  esac
  want=$(awk -v n="aeneas-$version-$platform.tar.gz" '$2 == n { print $1 }' proofs/aeneas.sha256)
  [[ -n "$want" ]] || { echo "proofs: no SHA-256 for $platform in proofs/aeneas.sha256" >&2; exit 1; }
  # The SHA-256 is in the name, so another release never answers for this one.
  dir=target/tools/aeneas-$want
  if [[ ! -d "$dir" ]]; then
    mkdir -p target/tools
    tmp=$(mktemp -d target/tools/aeneas.XXXXXX)
    trap 'rm -rf "$tmp"' EXIT
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 --max-time 900 -o "$tmp/a.tar.gz" \
      "https://github.com/AeneasVerif/aeneas/releases/download/$version/aeneas-$platform.tar.gz"
    got=$(sum "$tmp/a.tar.gz")
    [[ "$got" == "$want" ]] || { echo "proofs: SHA-256 $got, expected $want" >&2; exit 1; }
    mkdir "$tmp/unpacked"
    tar -xzf "$tmp/a.tar.gz" -C "$tmp/unpacked"
    mv "$tmp/unpacked" "$dir"
  fi
fi

out=target/proofs
mkdir -p "$out"
rm -f "$out/levels.llbc" "$out/Levels.lean" "$out/Levels.olean"
# Relative, as the path goes into the translation.
"$dir/charon" rustc --preset=aeneas --dest-file "$out/levels.llbc" -- \
  --crate-type=lib --crate-name=levels --edition=2024 -A dead_code --cfg aeneas src/levels.rs
"$dir/aeneas" -backend lean -dest "$out" "$out/levels.llbc" >"$out/aeneas.log" 2>&1 || { cat "$out/aeneas.log" >&2; exit 1; }

# Lean on the translation just made, and on the proofs with it, in the release's Lean library, whose `lean-toolchain` says which Lean
# that is. A warning fails, as an unfinished proof (`sorry`) is one.
here=$PWD
cd "$dir/backends/lean"
modules=$(grep -rhoE '^(public )?(meta )?import +(all +)?(Mathlib|Batteries)[A-Za-z0-9_.]*' --include='*.lean' Aeneas AeneasMeta |
  awk '{ print $NF }' | sort -u)
# Without a name it would fetch all of Mathlib.
[[ -n "$modules" ]] || { echo "proofs: no import of Mathlib in Aeneas's library" >&2; exit 1; }
xargs lake exe cache get <<<"$modules" >"$here/$out/lake.log" 2>&1 || { cat "$here/$out/lake.log" >&2; exit 1; }
lake env lean -R "$here/$out" -o "$here/$out/Levels.olean" "$here/$out/Levels.lean"
lean_path=$(lake env printenv LEAN_PATH)
LEAN_PATH=$lean_path:$here/$out lean -DwarningAsError=true "$here/proofs/levels/Proofs.lean" || {
  echo "proofs: Lean refuses proofs/levels/Proofs.lean" >&2
  exit 1
}
cd "$here"

lean_sums() { for file in Levels.lean Proofs.lean; do echo "$(sum "proofs/levels/$file")  $file"; done; }

# The code without its tests, as the test in src/levels.rs reads it.
hash=$(python3 -I -c 'import hashlib,sys
print(hashlib.sha256(open("src/levels.rs","rb").read().split(b"\n#[cfg(test)]\n")[0]).hexdigest())')
if [[ "$mode" == update ]]; then
  cp "$out/Levels.lean" proofs/levels/Levels.lean
  echo "$hash" >proofs/levels/levels.rs.sha256
  lean_sums >proofs/levels/lean.sha256
elif ! diff -u proofs/levels/Levels.lean "$out/Levels.lean" || [[ "$(cat proofs/levels/levels.rs.sha256)" != "$hash" ]]; then
  echo "proofs: proofs/levels is stale: run scripts/proofs.sh update" >&2
  exit 1
elif [[ "$(lean_sums)" != "$(cat proofs/levels/lean.sha256)" ]]; then
  echo "proofs: the proofs hold, but proofs/levels/lean.sha256 is of others: run scripts/proofs.sh update" >&2
  exit 1
fi
