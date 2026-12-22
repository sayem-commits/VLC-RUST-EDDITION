#!/usr/bin/env bash
# Puts the FFmpeg libraries into the folder "ffmpeg" and tells the next steps where they are.
set -euo pipefail
curl -fsSL --retry 5 -o ffmpeg.zip "$FFMPEG_URL/$FFMPEG_NAME.zip"
7z x -y ffmpeg.zip > /dev/null
rm ffmpeg.zip
mv "$FFMPEG_NAME" ffmpeg
{
  echo "FFMPEG_DIR=$(cygpath -m "$PWD/ffmpeg")"
  echo 'LIBCLANG_PATH=C:\Program Files\LLVM\bin'
} >> "$GITHUB_ENV"
# Programs that are not installed yet find the libraries there.
cygpath -w "$PWD/ffmpeg/bin" >> "$GITHUB_PATH"
