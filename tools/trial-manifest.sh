#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# A manifest for a trial of one extension, before its release: from its file
# in out/ (tools/build.sh, or the automation's artifact `built`) and its
# entry (<id>/manifest-entry.toml, else the one published in manifest.toml),
# writes out/trial/manifest.toml, with the published serial, that entry
# alone, the file named beside it and its SHA-256, and copies the file there.
#
#     tools/trial-manifest.sh pennylane
#
# For a profile of its own, made for the trial, never the one in use: a
# manifest's address left in Sioul's settings outlives the trial.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
id=${1:-}
case "$id" in
    "" | -* | *- | *[!a-z0-9-]*) echo "trial-manifest.sh: an extension's id, as: tools/trial-manifest.sh pennylane" >&2; exit 2 ;;
esac
[ -f "$id/Cargo.toml" ] || { echo "trial-manifest.sh: no extension $id here." >&2; exit 2; }
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$id/Cargo.toml" | head -n 1)
file="$id-$version.wasm"
[ -f "out/$file" ] || { echo "trial-manifest.sh: no out/$file: build it first (tools/build.sh $id)." >&2; exit 1; }
if [ -f "$id/manifest-entry.toml" ]; then from="$id/manifest-entry.toml"; else from=manifest.toml; fi
sha256=$(sha256sum "out/$file" | cut -d ' ' -f 1)
serial=$(sed -n 's/^serial = \([0-9]*\)$/\1/p' manifest.toml | head -n 1)
mkdir -p out/trial
# The entry of this id alone, its comments left out, its file and hash those of the trial.
awk -v id="$id" -v version="$version" -v file="$file" -v sha256="$sha256" '
    function flush() { if (ours) printf "%s", entry; entry = ""; ours = 0 }
    /^#/ { next }
    $0 == "[[extension]]" { flush(); inside = 1 }
    !inside { next }
    $0 == "id = \"" id "\"" { ours = 1 }
    /^version = / { $0 = "version = \"" version "\"" }
    /^file = / { $0 = "file = \"" file "\"" }
    /^sha256 = / { $0 = "sha256 = \"" sha256 "\"" }
    { entry = entry $0 "\n" }
    END { flush() }
' "$from" > out/trial/entry.new
[ -s out/trial/entry.new ] || { rm -f out/trial/entry.new; echo "trial-manifest.sh: no entry for $id in $from." >&2; exit 1; }
{
    printf '# A trial of %s %s, never published (tools/trial-manifest.sh).\nformat = 1\nserial = %s\n\n' "$id" "$version" "$serial"
    cat out/trial/entry.new
} > out/trial/manifest.toml
rm -f out/trial/entry.new
cp "out/$file" "out/trial/$file"
echo "out/trial/manifest.toml: $id $version, $sha256"
