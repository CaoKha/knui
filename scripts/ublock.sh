#!/usr/bin/env bash
# Makes resources.json: the page scripts of uBlock Origin that its filter lists call by name, in the form that the web
# engine reads. Also resources-license.txt, for who gets them from us. Needs Node 22.13 or later.
#   scripts/ublock.sh <folder>
set -euo pipefail

UBLOCK=1.78.2
UBLOCK_SHA256=2473a5c2dea1258df5e509a0ae952d605c970ceaa22170e9e6e3e01fd97a8863

for tool in curl node python3; do
  command -v "$tool" >/dev/null || { echo "Install $tool first." >&2; exit 1; }
done
# Node allows real paths only.
here=$(cd "$(dirname "$0")" && pwd -P)
folder=$(cd "$1" && pwd -P)
part=$(mktemp -d "$folder/ublock.XXXXXX")
trap 'rm -rf "$part"' EXIT

curl -fsSL --retry 3 -o "$part/ublock.zip" "https://github.com/gorhill/uBlock/releases/download/$UBLOCK/uBlock0_$UBLOCK.chromium.zip"
echo "$UBLOCK_SHA256  $part/ublock.zip" | sha256sum --check --quiet
python3 -I -m zipfile -e "$part/ublock.zip" "$part"

# It runs code of uBlock Origin, so it gets no more than this folder.
node --permission --allow-fs-read="$here/ublock.mjs" --allow-fs-read="$part" --allow-fs-write="$part" "$here/ublock.mjs" "$part"
{
  echo "resources.json has the page scripts of uBlock Origin $UBLOCK. Their source is at"
  echo "https://github.com/gorhill/uBlock/tree/$UBLOCK, and scripts/ublock.mjs of Knui makes the file of it."
  echo "Their license, which is not the one of Knui:"
  echo
  cat "$part/uBlock0.chromium/LICENSE.txt"
} > "$part/resources-license.txt"
mv "$part"/{resources.json,resources-license.txt} "$folder/"
