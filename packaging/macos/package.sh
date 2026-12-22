#!/usr/bin/env bash
# Makes "VLC Rust Edition.app" from target/release/vlc-rust, with the FFmpeg libraries inside,
# and packs it in dist/. Needs dylibbundler from Homebrew.
set -euo pipefail
cd "$(dirname "$0")/../.."
# Homebrew builds its libraries for the system they are installed on, so nothing older will do.
system=$(sw_vers -productVersion | cut -d. -f1).0
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app="dist/VLC Rust Edition.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks"
cp target/release/vlc-rust "$app/Contents/MacOS/"
cp assets/icon/vlc-rust.icns "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>VLC Rust Edition</string>
  <key>CFBundleDisplayName</key><string>VLC Rust Edition</string>
  <key>CFBundleIdentifier</key><string>io.github.sayem-commits.vlc-rust</string>
  <key>CFBundleExecutable</key><string>vlc-rust</string>
  <key>CFBundleIconFile</key><string>vlc-rust</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>$system</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSCameraUsageDescription</key><string>To show the picture of a camera.</string>
  <key>NSMicrophoneUsageDescription</key><string>To play and record the sound of a microphone.</string>
</dict></plist>
PLIST
packaging/licences.sh "$app/Contents/Resources/licences"
dylibbundler -od -b -x "$app/Contents/MacOS/vlc-rust" -d "$app/Contents/Frameworks/" -p @executable_path/../Frameworks/ > /dev/null
codesign --force --deep --sign - "$app"
"$app/Contents/MacOS/vlc-rust" --version
ditto -c -k --keepParent "$app" "dist/vlc-rust-$version-macos-$(uname -m).zip"
