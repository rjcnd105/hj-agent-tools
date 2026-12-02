#!/bin/sh
# Redraws HjDesk.icns from icon.swift. Run it after changing the drawing.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
swift "$here/icon.swift" "$work/1024.png"
set=$work/HjDesk.iconset
mkdir "$set"
for px in 16 32 128 256 512; do
  sips -z $px $px "$work/1024.png" --out "$set/icon_${px}x${px}.png" >/dev/null
  sips -z $((px * 2)) $((px * 2)) "$work/1024.png" --out "$set/icon_${px}x${px}@2x.png" >/dev/null
done
iconutil -c icns "$set" -o "$here/HjDesk.icns"
echo "$here/HjDesk.icns"
