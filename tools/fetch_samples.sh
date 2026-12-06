#!/usr/bin/env bash
# Downloads the sample raws used for checks into the given folder: raw.pixls.us (CC0),
# and with "hard", hard scenes for Auto from discuss.pixls.us PlayRaw threads (mostly
# CC BY-SA; thread numbers in docs/testing.md).
set -euo pipefail
dir="${1:?usage: fetch_samples.sh <folder> [hard]}"
mkdir -p "$dir"
get() { [ -s "$1" ] || curl -sSfL --retry 5 --retry-all-errors --retry-delay 3 -o "$1" "$2"; }
base=https://raw.pixls.us/data
for f in "Nikon/D3200/DSC_0059.NEF" "Nikon/Z%206/DSC_0750.NEF" "Nikon/D750/lossless_compressed_14_bit.NEF" \
         "Canon/EOS%20450D/_MG_7191.CR2"; do
  get "$dir/$(basename "$f")" "$base/$f"
done
if [ "${2:-}" = hard ]; then
  mkdir -p "$dir/hard"
  while read -r name hash; do
    get "$dir/hard/$name" "https://discuss.pixls.us/uploads/short-url/$hash"
  done <<'LIST'
n1_prague.NEF weEgrzQDOUmoVDGx8Q4HTmIS08V.NEF
n2_cat.NEF nUOJyNCwYere6QxhfihVZrEt3SP.NEF
n3_rain.CR2 gsSNsNkVpFw31QuEUWQ2gggUIFP.CR2
n4_sodium.CR2 iPwOrKFzxPZw5ti8SlDpHXeblqO.CR2
w1_museum.NEF 9loaxsnANvFN7F8vnO8qIvhl7fR.nef
w2_hdr.CR3 sTbUb5mBRUjpVfT50pC8lWxeZXA.CR3
s1_portrait.ARW fvSUwztV1q8xT54QDDrc3nIbHmr.ARW
s2_golden.ARW 3FNjEQYshbhxgSk8GmWDy0pwwW5.ARW
b1_backlit.NEF fw1RBhji62NqC3UzLF5eFxZs5B1.NEF
b2_sacre.NEF 3xfGhS7wMyYaqyGHBnsI669Rm7a.NEF
u1_tosun.ARW 3laG5KUPbrlFa1iAE47tgVZyz9V.ARW
u2_sunset.ARW lz10LZv9nbNHa8bfo7RWO2ogvhO.ARW
u3_monaco.RW2 cJgMCq7RNRrpblSoRxHNZERdEuP.RW2
h1_beach.NEF iQEwdYgC4pKyOxuPmmqYxmI5QJe.nef
LIST
fi
ls -la "$dir"
