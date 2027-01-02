#!/bin/sh
# Packages target/release/rcstalk as dist/rcstalk-<version>-x86_64.AppImage. From the repository root:
#
#   cargo build --release && linux/make-appimage.sh
#
# Needs appimagetool (https://github.com/AppImage/appimagetool/releases) on the PATH, or
# APPIMAGETOOL=<path>. RUNTIME=<path>: the AppImage runtime to embed; without it, appimagetool
# downloads the latest one. WebKitGTK and GTK are not bundled, see README.md.
set -eu

version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)
tool=${APPIMAGETOOL:-appimagetool}
dir=target/appdir
out="dist/rcstalk-$version-x86_64.AppImage"

[ -n "$version" ] || { echo "No version found in Cargo.toml" >&2; exit 1; }
command -v "$tool" >/dev/null || { echo "appimagetool not found: set APPIMAGETOOL" >&2; exit 1; }
[ -x target/release/rcstalk ] || { echo "Run cargo build --release first" >&2; exit 1; }

rm -rf "$dir"
install -D target/release/rcstalk "$dir/usr/bin/rcstalk"
install -D linux/AppRun "$dir/AppRun"
install -D -m 644 ui/fonts/LICENSE "$dir/usr/share/doc/rcstalk/LICENSE-NotoEmoji.txt"
install -D -m 644 linux/rcstalk.desktop "$dir/usr/share/applications/rcstalk.desktop"
install -D -m 644 linux/rcstalk.desktop "$dir/rcstalk.desktop"
# appimagetool wants a PNG. If ui/icons/app.svg changes: rsvg-convert -w 256 -h 256 (or any other tool).
install -D -m 644 linux/rcstalk.png "$dir/rcstalk.png"
install -D -m 644 linux/rcstalk.png "$dir/usr/share/icons/hicolor/256x256/apps/rcstalk.png"
install -D -m 644 ui/icons/app.svg "$dir/usr/share/icons/hicolor/scalable/apps/rcstalk.svg"
install -D -m 644 linux/io.github.guilamu.rcstalk.appdata.xml \
  "$dir/usr/share/metainfo/io.github.guilamu.rcstalk.appdata.xml"

mkdir -p dist
rm -f "$out"
ARCH=x86_64 "$tool" ${RUNTIME:+--runtime-file "$RUNTIME"} "$dir" "$out"
