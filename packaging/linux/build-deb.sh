#!/bin/bash
# Builds the Debian package (Ubuntu, Mint, Debian and their derivatives).
# Usage: build-deb.sh <snowfall binary> <tag, e.g. v0.1.6 or v0.1.6-pr.1> <output .deb>
set -euo pipefail
binary=$1 tag=$2 out=$3
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

# Debian orders `~` before anything, so a pre-release sorts below its final version: 0.1.6~pr.1 < 0.1.6.
version=${tag#v}
version=${version/-/\~}

pkg=$(mktemp -d)
trap 'rm -rf "$pkg"' EXIT
chmod 755 "$pkg"
install -Dm755 "$binary" "$pkg/usr/bin/snowfall"
install -Dm644 "$here/snowfall.desktop" "$pkg/usr/share/applications/snowfall.desktop"
install -Dm644 "$here/snowfall.png" "$pkg/usr/share/icons/hicolor/256x256/apps/snowfall.png"
install -Dm644 "$root/README.md" "$pkg/usr/share/doc/snowfall/README.md"
install -Dm644 "$root/LICENSE" "$pkg/usr/share/doc/snowfall/copyright"

size=$(du -sk "$pkg/usr" | cut -f1)
mkdir -p "$pkg/DEBIAN"
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: snowfall
Version: $version
Section: x11
Priority: optional
Architecture: amd64
Depends: libc6 (>= 2.35)
Recommends: curl
Installed-Size: $size
Maintainer: Tomjerri1 <Tomjerri1@users.noreply.github.com>
Homepage: https://github.com/Tomjerri1/Snowfall
Description: Snow on your desktop
 A transparent overlay that lets snow fall over the desktop and pile up on
 the windows, the panel and the bottom of the screen. Settings are in a
 window opened from the tray icon. Quit with Ctrl+Alt+Q.
CONTROL

dpkg-deb --root-owner-group --build "$pkg" "$out"
