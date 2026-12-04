#!/usr/bin/env bash
# Downloads the sample raws used for checks (raw.pixls.us, CC0) into the given folder.
set -euo pipefail
dir="${1:?usage: fetch_samples.sh <folder>}"
mkdir -p "$dir"
base=https://raw.pixls.us/data
for f in "Nikon/D3200/DSC_0059.NEF" "Nikon/Z%206/DSC_0750.NEF" "Nikon/D750/lossless_compressed_14_bit.NEF" \
         "Canon/EOS%20450D/_MG_7191.CR2"; do
  out="$dir/$(basename "$f")"
  [ -s "$out" ] || curl -sSfL --retry 5 --retry-all-errors --retry-delay 3 -o "$out" "$base/$f"
done
ls -la "$dir"
