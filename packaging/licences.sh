#!/usr/bin/env bash
# Collects the licences of what is in the program and next to it: `licences.sh FOLDER`.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p "$1"
cp assets/fonts/Inter-LICENSE.txt assets/fonts/Phosphor-LICENSE.txt packaging/ANGLE-LICENSE.txt "$1/"
for f in "${FFMPEG_DIR:-.}"/LICENSE*; do
  [ -f "$f" ] && cp "$f" "$1/FFmpeg-$(basename "$f" .txt).txt"
done
cat > "$1/FFmpeg.txt" <<'TEXT'
The libraries whose names start with av or sw are FFmpeg (https://ffmpeg.org). They are separate
files, which may be replaced by other builds of the same version. Source code: https://ffmpeg.org/download.html
and https://github.com/BtbN/FFmpeg-Builds, which these files come from.
TEXT
cat > "$1/ANGLE.txt" <<'TEXT'
libEGL.dll and libGLESv2.dll are ANGLE (https://angleproject.org), which draws with Direct3D 11. They
come from https://github.com/kivy/angle-builder, by way of https://pypi.org/project/kivy-deps.angle.
TEXT
{
  echo "Rust libraries in this program, with their licences and where their source code is:"
  echo
  cargo metadata --format-version 1 --locked --filter-platform "$(rustc -vV | sed -n 's/^host: //p')" ${CARGO_OFFLINE:+--offline} |
    jq -r '.packages[] | select(.name != "vlc-rust-edition") | "\(.name) \(.version): \(.license // "see its files"), \(.repository // "https://crates.io/crates/\(.name)")"' | sort
} > "$1/Rust-libraries.txt"
