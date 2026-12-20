#!/usr/bin/env bash
# Builds target/release/bundle/Devspace.app and Devspace-macos-<arch>.tar.gz (the update asset).
# The updater is compiled in only when DEVSPACE_UPDATE_PUBKEY is set (see README).
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m); [ "$arch" = arm64 ] && arch=aarch64

cargo build --release --locked

out=target/release/bundle
app="$out/Devspace.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/devspace "$app/Contents/MacOS/devspace"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Devspace</string>
  <key>CFBundleDisplayName</key><string>Devspace</string>
  <key>CFBundleIdentifier</key><string>com.saihanhtet.devspace</string>
  <key>CFBundleExecutable</key><string>devspace</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Ad-hoc signature: Apple Silicon refuses unsigned code. A Developer ID can replace "-" later.
codesign --force --deep --sign - "$app"

tar -czf "$out/Devspace-macos-$arch.tar.gz" -C "$out" Devspace.app
echo "$app"
echo "$out/Devspace-macos-$arch.tar.gz"
