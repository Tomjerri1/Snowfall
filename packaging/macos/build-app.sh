#!/bin/bash
# Builds Snowfall.app and, from it, the disk image people install from and the archive the updater installs.
# Usage: build-app.sh <snowfall binary> <tag, e.g. v0.1.6 or v0.1.6-pr.1> <output folder>
# Writes snowfall-<tag>-macos.dmg and snowfall-<tag>-macos-app.tar.gz into the output folder.
set -euo pipefail
binary=$1 tag=$2 out=$3
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
mkdir -p "$out"
out=$(cd "$out" && pwd)

# Bundle versions are plain numbers: a pre-release carries its final version.
version=${tag#v}
version=${version%%-*}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app="$work/Snowfall.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/snowfall"
chmod 755 "$app/Contents/MacOS/snowfall"
cp "$here/Snowfall.icns" "$app/Contents/Resources/Snowfall.icns"
# The license travels with every copy, as its Notices section requires.
cp "$root/LICENSE" "$app/Contents/Resources/LICENSE"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
# Apple Silicon runs only signed code; an ad-hoc signature (no developer account) is enough for that.
codesign --force --sign - "$app"
codesign --verify --strict "$app"

# The updater's archive: the bundle alone, as it is installed.
tar -czf "$out/snowfall-$tag-macos-app.tar.gz" -C "$work" Snowfall.app

# The disk image: the app next to a link to Applications, to drag it onto.
mkdir "$work/dmg"
cp -R "$app" "$work/dmg/"
ln -s /Applications "$work/dmg/Applications"
hdiutil create -volname Snowfall -srcfolder "$work/dmg" -ov -format UDZO "$out/snowfall-$tag-macos.dmg"
