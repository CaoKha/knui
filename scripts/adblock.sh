#!/usr/bin/env bash
# Gets what the web engine blocks ads with: the filter lists of uBlock Origin, with EasyList, and uBlock Origin's page
# scripts. Run it again to update the lists. Knui reads them when its web engine starts.
#   scripts/adblock.sh [folder]
set -euo pipefail

LISTS=https://ublockorigin.github.io/uAssetsCDN

for tool in curl python3; do
  command -v "$tool" >/dev/null || { echo "Install $tool first." >&2; exit 1; }
done
here=$(cd "$(dirname "$0")" && pwd)
folder=${1:-${XDG_DATA_HOME:-$HOME/.local/share}/knui/adblock}
mkdir -p "$folder"
# Beside its final place, so a stopped run changes nothing.
part=$(mktemp -d "$folder/part.XXXXXX")
trap 'rm -rf "$part"' EXIT

# The package has the page scripts. With your own build they are made here, which needs Node.
if [ -f "$here/resources.json" ]; then
  cp "$here/resources.json" "$part/"
else
  "$here/ublock.sh" "$part"
fi

for list in filters/{filters,badware,privacy,unbreak,quick-fixes}.min thirdparties/{easylist,easyprivacy}; do
  curl -fsSL --retry 3 --create-dirs -o "$part/$list.txt" "$LISTS/$list.txt"
  [ "$(wc -l < "$part/$list.txt")" -gt 100 ] || { echo "$list has no rules." >&2; exit 1; }
done
python3 -I "$here/adblock.py" "$part"
mv "$part"/{resources.json,ublock.txt,easylist.txt} "$folder/"
echo "Ready in $folder: $(cat "$folder"/*.txt | wc -l) rules. They count from the next start of Knui."
