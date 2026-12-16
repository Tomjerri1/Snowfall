#!/bin/bash
# Builds the AppImage: one file that runs on most distributions without installing.
# Usage: build-appimage.sh <snowfall binary> <output .AppImage>
set -euo pipefail
binary=$1 out=$2
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

# appimagetool and the AppImage runtime, pinned by version and checked by SHA-256 (as GitHub lists them): what is
# built here is signed and shipped to every installed copy.
tools=$(mktemp -d)
appdir=$(mktemp -d)
# mktemp makes the folder private (0700), and it becomes the image's root: other users could not enter it.
chmod 755 "$appdir"
trap 'rm -rf "$tools" "$appdir"' EXIT
fetch() {
    curl -fsSL --proto '=https' -o "$tools/$1" "$2"
    echo "$3  $tools/$1" | sha256sum --check --quiet
}
fetch appimagetool \
    https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
    ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
fetch runtime \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
    2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
chmod +x "$tools/appimagetool"

install -Dm755 "$binary" "$appdir/usr/bin/snowfall"
# The license travels with every copy, as its Notices section requires.
install -Dm644 "$root/LICENSE" "$appdir/usr/share/doc/snowfall/LICENSE"
install -Dm644 "$here/snowfall.desktop" "$appdir/snowfall.desktop"
install -Dm644 "$here/snowfall.png" "$appdir/snowfall.png"
install -Dm644 "$here/snowfall.png" "$appdir/usr/share/icons/hicolor/256x256/apps/snowfall.png"
ln -s snowfall.png "$appdir/.DirIcon"
cat > "$appdir/AppRun" <<'APPRUN'
#!/bin/sh
exec "$(dirname "$(readlink -f "$0")")/usr/bin/snowfall" "$@"
APPRUN
chmod +x "$appdir/AppRun"

# No FUSE on build machines: the tool runs itself unpacked.
ARCH=x86_64 "$tools/appimagetool" --appimage-extract-and-run --no-appstream \
    --runtime-file "$tools/runtime" "$appdir" "$out"
