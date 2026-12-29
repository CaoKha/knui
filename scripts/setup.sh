#!/usr/bin/env bash
# Gets this folder ready to build: build tools and Chromium (CEF). Safe to run again.
set -euo pipefail
. "$(dirname "$0")/env.sh"

# A CEF build with the H.264, AAC and HEVC codecs, which the official ones leave out. The version must
# be the one cef-dll-sys in Cargo.lock is made for.
CEF=158.0.7
CEF_BUILD=$CEF+g8900448+chromium-158.0.8127.108
CEF_SHA256=660cb52d5e8436c417173f503ef0ad0ebbb68bac2bd95da28665da672d2d6ff8
CEF_RELEASES=https://github.com/anomalyco/cef-builds/releases/download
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
cef=$CEF_PATH/$CEF/cef_linux_x86_64
# cef-dll-sys puts an official build here when cargo runs before this script.
if [ "$(jq -r .sha256 "$cef/archive.json" 2>/dev/null)" != "$CEF_SHA256" ]; then
  name=cef_binary_${CEF_BUILD}_linux64_minimal
  # Unpacked beside its final place, so a stopped run leaves nothing that looks finished.
  part=$CEF_PATH/part
  rm -rf "$part"
  mkdir -p "$part" "$(dirname "$cef")"
  curl -fsSL --retry 3 -o "$part/$name.tar.bz2" "$CEF_RELEASES/$CEF_BUILD/${name//+/%2B}.tar.bz2"
  echo "$CEF_SHA256  $part/$name.tar.bz2" | sha256sum --check --quiet
  tar -xjf "$part/$name.tar.bz2" -C "$part"
  # The layout cef-dll-sys looks for.
  mv "$part/$name/Resources"/* "$part/$name/"{CMakeLists.txt,cmake,include,libcef_dll,CREDITS.html,LICENSE.txt} "$part/$name/Release/"
  jq -n --arg name "$name.tar.bz2" --arg sha1 "$(sha1sum "$part/$name.tar.bz2" | cut -d' ' -f1)" --arg sha256 "$CEF_SHA256" \
    '{type: "minimal", name: $name, sha1: $sha1, sha256: $sha256}' > "$part/$name/Release/archive.json"
  rm -rf "$cef"
  mv "$part/$name/Release" "$cef"
  rm -rf "$part"
fi
echo "Ready. Next: . scripts/env.sh && scripts/gently.sh cargo build --release"
