#!/usr/bin/env bash
# Builds Knui and makes target/knui_amd64.deb of it, for Ubuntu 24.04 and newer. Run "setup.sh package" first.
# The package needs at least the libraries of the Ubuntu that it is made on. Needs Node 22.13 or later.
set -euo pipefail
. "$(dirname "$0")/env.sh"
cd "$K"

ABOUT=0.9.3
ABOUT_SHA256=3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4

for tool in curl dpkg-deb dpkg-shlibdeps jq node python3 strip; do
  command -v "$tool" >/dev/null || { echo "Install $tool first." >&2; exit 1; }
done
about=$K/.local/tools/$ABOUT_SHA256
if [ ! -x "$about/cargo-about" ]; then
  name=cargo-about-$ABOUT-x86_64-unknown-linux-musl
  curl -fsSL --retry 3 -o "$TMPDIR/about.tar.gz" "https://github.com/EmbarkStudios/cargo-about/releases/download/$ABOUT/$name.tar.gz"
  echo "$ABOUT_SHA256  $TMPDIR/about.tar.gz" | sha256sum --check --quiet
  mkdir -p "$about"
  tar -xzf "$TMPDIR/about.tar.gz" -C "$about" --strip-components=1
  rm "$TMPDIR/about.tar.gz"
fi

cargo build --release --locked
metadata=$(cargo metadata --locked --format-version 1)
version=$(jq -r '.packages[] | select(.name == "knui") | .version' <<<"$metadata")
rune=$(jq -r '.packages[] | select(.name == "rune") | .manifest_path' <<<"$metadata")
rune=${rune%/crates/rune/Cargo.toml}
cef=$(jq -r '.packages[] | select(.name == "cef-dll-sys") | .version | sub(".*\\+"; "")' <<<"$metadata")

root=$K/target/package
app=$root/opt/knui
doc=$root/usr/share/doc/knui
rm -rf "$root"
mkdir -p "$app" "$doc" "$root"/{DEBIAN,usr/bin,usr/lib/systemd/user}

# The official Chromium, without what is only for building. It has the version that the programs are built with.
[ "$(jq -r '.name | split("+")[0]' "$CEF_OFFICIAL/archive.json")" = "cef_binary_$cef" ] ||
  { echo "Run scripts/setup.sh package first." >&2; exit 1; }
cp -R "$CEF_OFFICIAL/." "$app"
rm -r "$app"/{CMakeLists.txt,archive.json,cmake,include,libcef_dll}
mv "$app/CREDITS.html" "$doc/chromium-credits.html"
mv "$app/LICENSE.txt" "$doc/cef-license.txt"
install -t "$app" target/release/{knui,knui-mcp,knui-server,knui-web} scripts/adblock.sh
install -m 644 -t "$app" scripts/adblock.py
scripts/ublock.sh "$app"
mv "$app/resources-license.txt" "$doc/ublock-license.txt"
strip --strip-unneeded "$app"/{knui,knui-mcp,knui-server,knui-web,*.so*}
ln -s /opt/knui/{knui,knui-mcp,knui-server} "$root/usr/bin"

install -Dm 644 packaging/apparmor/knui "$root/etc/apparmor.d/knui"
install -Dm 644 packaging/apport/knui "$root/etc/apport/report-ignore/knui"
install -Dm 644 packaging/knui.desktop "$root/usr/share/applications/knui.desktop"
install -Dm 644 packaging/knui.svg "$root/usr/share/icons/hicolor/scalable/apps/knui.svg"
install -m 644 packaging/knui-adblock.timer "$root/usr/lib/systemd/user"
sed 's|^ExecStart=.*|ExecStart=/opt/knui/adblock.sh|' packaging/knui-adblock.service > "$root/usr/lib/systemd/user/knui-adblock.service"

install -m 644 LICENSE "$doc/copyright"
install -m 644 crates/knui/icons/LICENSES.md "$doc/icons.md"
install -m 644 "$rune/THIRD_PARTY_NOTICES.md" "$doc/rune.md"
"$about/cargo-about" generate --locked --fail -c packaging/about.toml -o "$doc/libraries.txt" packaging/about.hbs

# What the programs are linked with. dpkg-shlibdeps wants a folder of a source package.
source=$K/target/shlibdeps
mkdir -p "$source/debian"
printf 'Source: knui\n\nPackage: knui\nArchitecture: amd64\n' > "$source/debian/control"
linked=$(cd "$source" && dpkg-shlibdeps -O --ignore-missing-info -l"$app" "$app"/{knui,knui-mcp,knui-server,knui-web,libcef.so})
# And what they load by name.
loaded="libegl1, libfontconfig1, libvulkan1, libwayland-client0, libwayland-egl1, libx11-xcb1, libxcursor1, libxi6, libxkbcommon-x11-0"
cat > "$root/DEBIAN/control" <<END
Package: knui
Version: $version
Architecture: amd64
Maintainer: Knui <https://github.com/CaoKha/knui/issues>
Homepage: https://github.com/CaoKha/knui
Section: devel
Priority: optional
Installed-Size: $(du -sk --exclude=DEBIAN "$root" | cut -f1)
Depends: ${linked#shlibs:Depends=}, $loaded, curl, git, python3
Recommends: apparmor, xwayland
Suggests: gh
Description: Coding agents beside live web pages
 A desktop app that runs coding agents in terminals, beside web pages in a
 Chromium of its own.
END
printf '%s\n' /etc/apparmor.d/knui /etc/apport/report-ignore/knui > "$root/DEBIAN/conffiles"
install -t "$root/DEBIAN" packaging/deb/{postinst,prerm}

chmod -R u=rwX,go=rX "$root"
dpkg-deb --root-owner-group --build "$root" target/knui_amd64.deb
