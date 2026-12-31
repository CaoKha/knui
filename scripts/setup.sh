#!/usr/bin/env bash
# Gets this folder ready to build: build tools and Chromium (CEF). Safe to run again.
#   scripts/setup.sh [package]   with "package" also the Chromium that package.sh puts in the package
set -euo pipefail
. "$(dirname "$0")/env.sh"

# Your own build gets a CEF build with the H.264, AAC and HEVC codecs. The package gets the official one of the same
# version, without them: they are patented, and who distributes them may need a license. The version must be the one
# cef-dll-sys in Cargo.lock is made for.
CEF=158.0.7
CEF_BUILD=$CEF+g8900448+chromium-158.0.8127.108
WHEELS=https://files.pythonhosted.org/packages

[ "$(uname -m)" = x86_64 ] || { echo "Only x86_64 is set up here." >&2; exit 1; }
for tool in bzip2 c++ cc curl jq python3 rustup; do
  command -v "$tool" >/dev/null || { echo "Install $tool first." >&2; exit 1; }
done
free_gb=$(df --output=avail -BG "$K" | tail -1 | tr -dc 0-9)
[ "$free_gb" -ge 10 ] || { echo "Only $free_gb GB of disk free, 10 needed." >&2; exit 1; }

rustup run "$RUSTUP_TOOLCHAIN" rustc -V >/dev/null 2>&1 ||
  rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --component clippy,rustfmt --no-self-update

# A tool from its Python wheel, which is a zip: name, path of the program in it, download, SHA-256.
get_tool() {
  local name=$1 program=$2 url=$3 sha=$4 dir=$K/.local/tools/$4
  if [ ! -x "$dir/$program" ]; then
    curl -fsSL --retry 3 -o "$TMPDIR/$name.whl" "$WHEELS/$url"
    echo "$sha  $TMPDIR/$name.whl" | sha256sum --check --quiet
    python3 -I -m zipfile -e "$TMPDIR/$name.whl" "$dir"
    rm "$TMPDIR/$name.whl"
    chmod +x "$dir/$program"
  fi
  mkdir -p "$K/.local/tools/bin"
  ln -sfn "../$sha/$program" "$K/.local/tools/bin/$name"
}
get_tool cmake cmake/data/bin/cmake \
  5c/ca/22ec0453672516eea31f2fc245505b7aef435e5b4b9d76a08b846fafc0c9/cmake-4.5.1-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl \
  05f9049726eea26e73392069898c454035e0e27b81a0b17bbaab92250e38fe08
get_tool ninja ninja-1.13.2.data/scripts/ninja \
  6e/53/ebfed7b689c338dd8ebeec9c0730c8d56821292f14e2536e5f3ef1a05744/ninja-1.13.2-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl \
  65a24341b5ac09fcadcc37082660be40a94174e51a937fabf6e2cae26225fa2c

grep -q "+$CEF\"" < <(grep -A1 '^name = "cef-dll-sys"$' "$K/Cargo.lock") ||
  { echo "Cargo.lock's cef-dll-sys isn't made for CEF $CEF. Change the pins in this script with it." >&2; exit 1; }
# Chromium in the layout that cef-dll-sys looks for: folder, address without the file's name, SHA-256.
get_cef() {
  local cef=$1 from=$2 sha=$3 name=cef_binary_${CEF_BUILD}_linux64_minimal
  # cef-dll-sys puts an official build in its folder when cargo runs before this script.
  [ "$(jq -r .sha256 "$cef/archive.json" 2>/dev/null)" != "$sha" ] || return 0
  # Unpacked beside its final place, so a stopped run leaves nothing that looks finished.
  local part=$cef.part
  rm -rf "$part"
  mkdir -p "$part"
  curl -fsSL --retry 3 -o "$part/$name.tar.bz2" "$from/${name//+/%2B}.tar.bz2"
  echo "$sha  $part/$name.tar.bz2" | sha256sum --check --quiet
  tar -xjf "$part/$name.tar.bz2" -C "$part"
  mv "$part/$name/Resources"/* "$part/$name/"{CMakeLists.txt,cmake,include,libcef_dll,CREDITS.html,LICENSE.txt} "$part/$name/Release/"
  jq -n --arg name "$name.tar.bz2" --arg sha1 "$(sha1sum "$part/$name.tar.bz2" | cut -d' ' -f1)" --arg sha256 "$sha" \
    '{type: "minimal", name: $name, sha1: $sha1, sha256: $sha256}' > "$part/$name/Release/archive.json"
  rm -rf "$cef"
  mv "$part/$name/Release" "$cef"
  rm -rf "$part"
}
get_cef "$CEF_PATH/$CEF/cef_linux_x86_64" "https://github.com/anomalyco/cef-builds/releases/download/$CEF_BUILD" \
  660cb52d5e8436c417173f503ef0ad0ebbb68bac2bd95da28665da672d2d6ff8
[ "${1:-}" != package ] || get_cef "$CEF_OFFICIAL" https://cef-builds.spotifycdn.com \
  c3000d1c405d083ecc8607908a1c211a1ea069c208a129de32d1fdf462381085
echo "Ready. Next: . scripts/env.sh && scripts/gently.sh cargo build --release"
