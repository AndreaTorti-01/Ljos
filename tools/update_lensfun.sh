#!/usr/bin/env bash
# Regenerates data/lensfun-db.xml.gz from the official lensfun database (CC BY-SA 3.0).
# Each XML document is separated by a line containing only "<!--LJOS-SPLIT-->".
set -euo pipefail
tmp=$(mktemp -d)
curl -sSL https://lensfun.github.io/db/version_2.tar.bz2 | tar -xj -C "$tmp"
out="$(dirname "$0")/../data/lensfun-db.xml.gz"
( for f in $(find "$tmp" -name '*.xml' | sort); do cat "$f"; printf '\n<!--LJOS-SPLIT-->\n'; done ) | gzip -9 > "$out"
rm -rf "$tmp"
echo "wrote $out"
