#!/usr/bin/env bash
# Puts FFmpeg and ANGLE into the folder "ffmpeg" and tells the next steps where they are.
set -euo pipefail
fetch() { # ADDRESS SHA-256
  curl -fsSL --retry 5 -o fetched.zip "$1"
  if [ -n "${2:-}" ]; then echo "$2 *fetched.zip" | sha256sum -c -; fi
}
fetch "$FFMPEG_URL/$FFMPEG_NAME.zip"
7z x -y fetched.zip > /dev/null
mv "$FFMPEG_NAME" ffmpeg
# ANGLE draws OpenGL with Direct3D 11.
fetch "$ANGLE_URL" "$ANGLE_SHA256"
7z e -y -offmpeg/bin fetched.zip '*/angle/bin/libEGL.dll' '*/angle/bin/libGLESv2.dll' -r > /dev/null
rm fetched.zip
ls -l ffmpeg/bin
{
  echo "FFMPEG_DIR=$(cygpath -m "$PWD/ffmpeg")"
  echo 'LIBCLANG_PATH=C:\Program Files\LLVM\bin'
} >> "$GITHUB_ENV"
# Programs that are not installed yet find the libraries there.
cygpath -w "$PWD/ffmpeg/bin" >> "$GITHUB_PATH"
