#!/usr/bin/env bash
# Builds qtty.app from a release build and installs it in /Applications (or the folder given),
# so Spotlight, Raycast and the Dock can open it. Run it again after pulling changes.
#
#   scripts/macos-app.sh [destination folder]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
dest="${1:-/Applications}"
version="$(sed -n 's/^    version: "\(.*\)"/\1/p' "$root/package.blood" | head -1)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

"$root/scripts/build.sh"

# The icon: Quick Look renders the SVG faithfully but on white, so a mask of the tile's
# rounded square (the same rect as in the SVG) takes the white away.
qlmanage -t -s 1024 -o "$work" "$root/assets/qtty.svg" >/dev/null
magick -size 1024x1024 xc:black -fill white -draw "roundrectangle 100,100 923,923 185,185" "$work/mask.png"
magick "$work/qtty.svg.png" "$work/mask.png" -alpha off -compose CopyOpacity -composite "$work/icon.png"
mkdir "$work/qtty.iconset"
for size in 16 32 128 256 512; do
  sips -z $size $size "$work/icon.png" --out "$work/qtty.iconset/icon_${size}x${size}.png" >/dev/null
  sips -z $((size * 2)) $((size * 2)) "$work/icon.png" --out "$work/qtty.iconset/icon_${size}x${size}@2x.png" >/dev/null
done

app="$work/qtty.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
iconutil -c icns "$work/qtty.iconset" -o "$app/Contents/Resources/qtty.icns"
cp "$root/target/qtty" "$app/Contents/MacOS/qtty"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>qtty</string>
  <key>CFBundleDisplayName</key><string>qtty</string>
  <key>CFBundleIdentifier</key><string>dev.qtty.app</string>
  <key>CFBundleExecutable</key><string>qtty</string>
  <key>CFBundleIconFile</key><string>qtty</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key><string>15.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$app"

mkdir -p "$dest"
rm -rf "$dest/qtty.app"
mv "$app" "$dest/qtty.app"
# Tell Launch Services (and so Spotlight and Raycast) about the new copy.
if [[ "$dest" == /Applications ]]; then
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$dest/qtty.app"
fi
echo "qtty $version → $dest/qtty.app"
