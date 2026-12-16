#!/bin/bash
# Build a release binary and package it as Topa.app inside a disk image.
#
#   scripts/package-macos.sh
#
# Output (in dist/): topa-<version>-macos-<arch>.dmg and its .sha256.
# The app is ad-hoc signed, not notarized. Run on macOS only.
set -euo pipefail

cd "$(dirname "$0")/.."

[ "$(uname -s)" = "Darwin" ] || { echo "macOS only" >&2; exit 1; }

version=$(awk -F'"' '/^version *=/ { print $2; exit }' Cargo.toml)
arch=$(uname -m)
bundle_id=${TOPA_BUNDLE_ID:-io.github.harrislabs.topa}
name="topa-${version}-macos-${arch}"

cargo build --release -p topa-app

rm -rf dist/stage dist/Topa.app
mkdir -p dist/stage dist/Topa.app/Contents/MacOS
cp target/release/topa dist/Topa.app/Contents/MacOS/topa
mkdir -p dist/Topa.app/Contents/Resources
cp assets/icon/topa.icns dist/Topa.app/Contents/Resources/topa.icns

cat > dist/Topa.app/Contents/Info.plist <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Topa</string>
  <key>CFBundleDisplayName</key><string>Topa</string>
  <key>CFBundleIdentifier</key><string>${bundle_id}</string>
  <key>CFBundleExecutable</key><string>topa</string>
  <key>CFBundleIconFile</key><string>topa</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
</dict>
</plist>
PLIST

codesign --force --deep --sign - dist/Topa.app

cp -R dist/Topa.app dist/stage/Topa.app
ln -s /Applications dist/stage/Applications
rm -f "dist/${name}.dmg"
hdiutil create -volname "Topa ${version}" -srcfolder dist/stage -ov -format UDZO "dist/${name}.dmg" >/dev/null
rm -rf dist/stage

(cd dist && shasum -a 256 "${name}.dmg" > "${name}.dmg.sha256")
echo "Created dist/${name}.dmg"
cat "dist/${name}.dmg.sha256"
