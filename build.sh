#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Build a release binary and pack it into portable archives.
#
#   ./build.sh              build and pack (needs network the first time)
#   ./build.sh --offline    same, but only from the local crate cache
#   ./build.sh --quick      only the binary, no archives
#
set -euo pipefail
cd "$(dirname "$0")"

offline=""
quick=0
for arg in "$@"; do
    case "$arg" in
        --offline) offline="--offline" ;;
        --quick) quick=1 ;;
        *) echo "usage: $0 [--offline] [--quick]" >&2; exit 2 ;;
    esac
done

command -v cargo >/dev/null || {
    echo "cargo not found — install Rust from https://rustup.rs" >&2
    exit 1
}

# Building thousands of object files on a network share is painfully slow, so
# keep the target directory on the local disk unless the caller chose one.
if [[ -z "${CARGO_TARGET_DIR:-}" ]]; then
    export CARGO_TARGET_DIR="$HOME/.cargo-target-$(basename "$PWD")"
fi

echo "==> release build (target: $CARGO_TARGET_DIR)"
cargo build --release $offline

bin="$CARGO_TARGET_DIR/release/notched-music"
version="$( "$bin" --version | awk '{print $NF}' )"
arch="$(uname -m)"
name="notched-music-${version}-linux-${arch}"
stage="dist/$name"

if [[ $quick == 1 ]]; then
    echo "==> binary: $bin"
    exit 0
fi

# Old archives sitting next to the new ones are the ones people copy to another
# machine by mistake.
for stale in dist/notched-music-* dist/NotchedMusic.AppDir; do
    if [ ! -e "$stale" ]; then
        continue
    fi
    case "$stale" in
        *"${version}-linux-${arch}"*) continue ;;
        dist/NotchedMusic.AppDir) continue ;;
    esac
    echo "==> removing stale $stale"
    rm -rf "$stale"
done

echo "==> staging $stage"
rm -rf "$stage"
mkdir -p "$stage/docs"
cp "$bin" "$stage/notched-music"
cp README.md LICENSE NOTICE "$stage/"
cp docs/USAGE.md docs/DEVELOPMENT.md docs/oberflaeche.png "$stage/docs/" 2>/dev/null || true
sed "s|@VERSION@|$version|g" packaging/README-FIRST.txt > "$stage/README-FIRST.txt"

# The desktop entry has to point at the files next to it, so it is generated
# with a relative Exec and installed by install.sh from the unpacked folder.
sed -e "s|@VERSION@|$version|g" packaging/notchedmusic.desktop.in > "$stage/notchedmusic.desktop"
cp packaging/notchedmusic.svg "$stage/notchedmusic.svg"
cp packaging/install.sh "$stage/install.sh"
chmod +x "$stage/install.sh"

echo "==> archives"
tar czf "dist/$name.tar.gz" -C dist "$name"

# Self-extracting archive: a shell header followed by a tar.gz.  The header
# counts its own lines, so the payload start is known after concatenation.
# It is meant to be run as `sh file.run`: a download from a release page has no
# executable bit, and telling people to chmod first is how they end up thinking
# the archive is broken.
header="$(mktemp)"
{
    echo '#!/bin/sh'
    echo '# Self-extracting Notched Music.  Optional argument: target directory.'
    echo '# Run it with:  sh notched-music-VERSION-linux-x86_64.run [target directory]'
    echo 'set -e'
    echo 'payload=__PAYLOAD_LINE__'
    echo 'dest=${1:-$HOME/.local/share/notchedmusic}'
    # A copy through a chat program or a half-finished download truncates the
    # archive part; that is worth saying out loud instead of failing quietly.
    echo 'if ! tail -n +"$payload" "$0" | gzip -t 2>/dev/null; then'
    echo '    echo "the archive inside this file is not valid gzip: it was cut off" >&2'
    echo '    echo "(browser download or chat copy: check the file size)" >&2'
    echo '    exit 1'
    echo 'fi'
    echo 'mkdir -p "$dest"'
    echo 'tail -n +"$payload" "$0" | tar xzf - -C "$dest" --strip-components=1'
    # tar keeps the modes, but a filesystem mounted noexec-ish or a Windows
    # hop does not, and then "command not found" points at the wrong file.
    echo 'chmod +x "$dest/notched-music" "$dest/install.sh" 2>/dev/null || true'
    echo 'echo "installed into $dest"'
    echo 'echo "run it with: $dest/notched-music"'
    # Without this the shell would keep reading the tar.gz as script lines.
    echo 'exit 0'
} > "$header"
lines=$(grep -c '' "$header")
sed -i "s|__PAYLOAD_LINE__|$((lines + 1))|" "$header"
{ cat "$header"; cat "dist/$name.tar.gz"; } > "dist/$name.run"
rm -f "$header"
chmod +x "dist/$name.run"

# An AppImage that cannot start is the classic packaging failure and it stays
# invisible until somebody double-clicks the file: the runtime needs a FUSE
# library the target machine may not ship, and a broken AppRun shows up as
# "Exec format error".  So build it and run it right here.
check_appimage() {
    local image=$1
    if [ ! -f "$image" ]; then
        return 0
    fi
    if "$image" --version >/dev/null 2>&1; then
        echo "AppImage starts here (with FUSE)"
    elif APPIMAGE_EXTRACT_AND_RUN=1 "$image" --version >/dev/null 2>&1; then
        echo "AppImage starts here without FUSE (unpacks to a temporary directory)"
    else
        echo "the AppImage does not start on this machine — do not ship it" >&2
        exit 1
    fi
}

# AppImage, if the tools happen to be around (they usually are not on a plain
# desktop machine — CI has them).
appdir="dist/NotchedMusic.AppDir"
appimage="dist/notched-music-${version}-x86_64.AppImage"
if command -v mksquashfs >/dev/null 2>&1; then
    echo "==> AppImage"
    rm -rf "$appdir"
    mkdir -p "$appdir/usr/bin"
    cp "$bin" "$appdir/usr/bin/notched-music"
    cp packaging/notchedmusic.svg "$appdir/notchedmusic.svg"
    sed -e "s|@VERSION@|$version|g" packaging/notchedmusic.desktop.in \
        | sed 's|^Exec=.*|Exec=notched-music %F|' > "$appdir/notchedmusic.desktop"
    # AppRun is the entry point the runtime execs, so its first line has to be
    # a shebang.  An earlier version prepended a stray "2" here: every image
    # built with it died with "Exec format error" and nobody noticed, because
    # CI never ran the image.
    cp packaging/AppRun.sh "$appdir/AppRun"
    chmod +x "$appdir/AppRun" "$appdir/usr/bin/notched-music"
    if command -v appimagetool >/dev/null 2>&1; then
        ARCH=x86_64 appimagetool "$appdir" "$appimage" ||
            echo "appimagetool failed (that is not fatal)" >&2
    else
        echo "mksquashfs is there but appimagetool is not: AppDir left in $appdir"
    fi
    check_appimage "$appimage"
    # The AppDir is a build temporary; leaving it in dist/ invites copying the
    # wrong thing.  It stays only when appimagetool was missing.
    [ -f "$appimage" ] && rm -rf "$appdir"
else
    echo "no mksquashfs: skipping the AppImage (the tar.gz and .run are complete)"
fi

echo
echo "==> results"
ls -l dist/*.tar.gz dist/*.run dist/*.AppImage 2>/dev/null || ls -l dist
echo
echo "binary size: $(du -h "$bin" | cut -f1), shared libraries it needs:"
ldd "$bin" | sed 's/^\s*/  /'
