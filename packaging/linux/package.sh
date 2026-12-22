#!/usr/bin/env bash
# Packs target/release/vlc-rust with the FFmpeg libraries from the folder FFMPEG_DIR, as a Debian
# package and as an archive that runs from any folder. Both end up in dist/.
# The program has to look for its libraries in `$ORIGIN/lib:$ORIGIN/../lib/vlc-rust`; see the
# workflow for the linker option. Needs patchelf and dpkg-dev.
set -euo pipefail
cd "$(dirname "$0")/../.."
: "${FFMPEG_DIR:?has to name the folder of a shared FFmpeg build}"
exe=${EXE:-target/release/vlc-rust}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(dpkg --print-architecture)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# The program, and every library of FFmpeg that it or one of them needs.
mkdir -p "$work/lib"
needs() { readelf -d "$1" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p'; }
collect() {
  local n
  for n in $(needs "$1"); do
    if [ -e "$FFMPEG_DIR/lib/$n" ] && [ ! -e "$work/lib/$n" ]; then
      install -m644 "$(readlink -f "$FFMPEG_DIR/lib/$n")" "$work/lib/$n"
      patchelf --set-rpath '$ORIGIN' "$work/lib/$n"
      collect "$work/lib/$n"
    fi
  done
}
collect "$exe"
[ -e "$(echo "$work"/lib/libavcodec.so.*)" ] || { echo "no FFmpeg libraries in $FFMPEG_DIR/lib" >&2; exit 1; }
packaging/licences.sh "$work/licences"

# The archive.
name="vlc-rust-$version-linux-$(uname -m)"
top="$work/$name"
install -Dm755 "$exe" "$top/vlc-rust"
cp -r "$work/lib" "$work/licences" "$top/"
install -Dm644 packaging/linux/vlc-rust.desktop assets/icon/vlc-rust.png README.md -t "$top"
mkdir -p dist
tar -C "$work" -cJf "dist/$name.tar.xz" "$name"

# The package.
root="$work/deb"
install -Dm755 "$exe" "$root/usr/bin/vlc-rust"
mkdir -p "$root/usr/lib/vlc-rust" "$root/usr/share/doc/vlc-rust" "$root/DEBIAN"
cp "$work"/lib/* "$root/usr/lib/vlc-rust/"
cp -r "$work/licences" "$root/usr/share/doc/vlc-rust/"
install -Dm644 packaging/linux/vlc-rust.desktop "$root/usr/share/applications/vlc-rust.desktop"
install -Dm644 assets/icon/vlc-rust.png "$root/usr/share/icons/hicolor/256x256/apps/vlc-rust.png"
# dpkg-shlibdeps works out which packages the libraries of the system come from.
mkdir -p "$work/src/debian"
printf 'Source: vlc-rust\n\nPackage: vlc-rust\nArchitecture: any\n' > "$work/src/debian/control"
deps=$(cd "$work/src" && dpkg-shlibdeps -O -x vlc-rust -l"$root/usr/lib/vlc-rust" "$root/usr/bin/vlc-rust" "$root"/usr/lib/vlc-rust/* | sed -n 's/^shlibs:Depends=//p')
cat > "$root/DEBIAN/control" <<CONTROL
Package: vlc-rust
Version: $version
Architecture: $arch
Maintainer: sayem-commits <sayem-commits@users.noreply.github.com>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: $deps, libgl1, libegl1, libxkbcommon0
Recommends: libasound2-plugins, zenity | kdialog
Section: video
Priority: optional
Homepage: https://github.com/sayem-commits/VLC-RUST-EDDITION
Description: Media player written in Rust, with the features of VLC
 Plays nearly every video and audio format, discs and network streams, with
 subtitles, an equaliser, picture effects, conversion and a remote control.
CONTROL
dpkg-deb --build --root-owner-group -Zxz "$root" "dist/vlc-rust_${version}_${arch}.deb"
ls -l dist
