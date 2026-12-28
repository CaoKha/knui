#!/usr/bin/env bash
# Gets what the web engine blocks ads with: the filter lists of uBlock Origin, with EasyList, and uBlock Origin's page
# scripts. Run it again to update the lists. knui reads them when its web engine starts.
#   scripts/adblock.sh [folder]
set -euo pipefail

UBLOCK=1.78.2
UBLOCK_SHA256=2473a5c2dea1258df5e509a0ae952d605c970ceaa22170e9e6e3e01fd97a8863
LISTS=https://ublockorigin.github.io/uAssetsCDN

for tool in curl node python3; do
  command -v "$tool" >/dev/null || { echo "Install $tool first." >&2; exit 1; }
done
here=$(cd "$(dirname "$0")" && pwd)
folder=${1:-${XDG_DATA_HOME:-$HOME/.local/share}/knui/adblock}
mkdir -p "$folder"
# Beside its final place, so a stopped run changes nothing.
part=$(mktemp -d "$folder/part.XXXXXX")
trap 'rm -rf "$part"' EXIT

curl -fsSL --retry 3 -o "$part/ublock.zip" "https://github.com/gorhill/uBlock/releases/download/$UBLOCK/uBlock0_$UBLOCK.chromium.zip"
echo "$UBLOCK_SHA256  $part/ublock.zip" | sha256sum --check --quiet
python3 -I -m zipfile -e "$part/ublock.zip" "$part/ublock"

for list in filters/{filters,badware,privacy,unbreak,quick-fixes}.min thirdparties/{easylist,easyprivacy}; do
  curl -fsSL --retry 3 --create-dirs -o "$part/$list.txt" "$LISTS/$list.txt"
  [ "$(wc -l < "$part/$list.txt")" -gt 100 ] || { echo "$list has no rules." >&2; exit 1; }
done

# It runs code of uBlock Origin, so it gets no more than this folder.
node --permission --allow-fs-read="$here/adblock.mjs" --allow-fs-read="$part" --allow-fs-write="$part" "$here/adblock.mjs" "$part"
mv "$part"/{resources.json,ublock.txt,easylist.txt} "$folder/"
echo "Ready in $folder: $(cat "$folder"/*.txt | wc -l) rules. They count from the next start of knui."
