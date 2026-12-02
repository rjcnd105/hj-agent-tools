#!/bin/sh
# Builds hj-desk and wraps the binary in a macOS app bundle.
#   sh bundle.sh <path/to/HjDesk.app> <bundle id>
# PROFILE=release for a release build. The bundle is assembled beside its path
# and swapped in only when complete, so a failed build leaves the old one.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
app=$1
id=$2
profile=${PROFILE:-debug}
flag=; [ "$profile" = release ] && flag=--release
cargo build --offline $flag --manifest-path "$here/Cargo.toml" -p hj-desk
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/Cargo.toml" | head -n 1)
mkdir -p "$(dirname "$app")"
next="$app.next"
rm -rf "$next"
mkdir -p "$next/Contents/MacOS" "$next/Contents/Resources"
target_dir=${CARGO_TARGET_DIR:-$here/target}
cp "$target_dir/$profile/hj-desk" "$next/Contents/MacOS/hj-desk"
cp "$here/assets/HjDesk.icns" "$next/Contents/Resources/HjDesk.icns"
cat > "$next/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$id</string>
  <key>CFBundleName</key><string>HjDesk</string>
  <key>CFBundleDisplayName</key><string>HjDesk</string>
  <key>CFBundleExecutable</key><string>hj-desk</string>
  <key>CFBundleIconFile</key><string>HjDesk</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version:-0.0.0}</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$next" >/dev/null 2>&1 || true
rm -rf "$app"
mv "$next" "$app"
# Tell Launch Services now, so Spotlight and launchers such as Raycast list it without waiting.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app" 2>/dev/null || true
echo "$app"
