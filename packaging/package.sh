#!/usr/bin/env bash
# Packs target/release/vlc-rust.exe with the libraries from the folder FFMPEG_DIR (FFmpeg and ANGLE),
# as an installer and as an archive that runs from any folder. Both end up in dist/. Run it in Git Bash;
# it needs Inno Setup 6, 7-Zip and jq.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${FFMPEG_DIR:?has to name the folder of a shared FFmpeg build, with the libraries of ANGLE in bin}"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name="vlc-rust-$version-windows-x64"
rm -rf dist/vlc-rust
mkdir -p dist/vlc-rust
cp target/release/vlc-rust.exe "$FFMPEG_DIR"/bin/*.dll dist/vlc-rust/
packaging/licences.sh dist/vlc-rust/licences
MSYS2_ARG_CONV_EXCL='*' "/c/Program Files (x86)/Inno Setup 6/ISCC.exe" /Qp "/DVersion=$version" 'packaging\setup.iss'
mv dist/vlc-rust "dist/$name"
(cd dist && rm -f "$name.zip" && 7z a -mx=9 "$name.zip" "$name" > /dev/null)
ls -l dist
