#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
#
# Install Notched Music for the current user: a link in ~/.local/bin and a
# menu entry.  Run from the unpacked release folder.
#
# Plain POSIX sh throughout: on Debian and Ubuntu /bin/sh is dash, and dash's
# test builtin does not know `==`.  With that written here, --check quietly
# installed instead of only reporting.
#
#   ./install.sh              install
#   ./install.sh --uninstall  remove both again
#   ./install.sh --check      say what would happen, change nothing
#
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin="$here/notched-music"
desktop="$here/notchedmusic.desktop"
svg="$here/notchedmusic.svg"
link="$HOME/.local/bin/notched-music"
link2="$HOME/.local/bin/notchedmusic"
menu="$HOME/.local/share/applications/notchedmusic.desktop"
icon="$HOME/.local/share/icons/hicolor/scalable/apps/notchedmusic.svg"

uninstall=0
check=0
for arg in "$@"; do
    case $arg in
        --uninstall) uninstall=1 ;;
        --check) check=1 ;;
        *) echo "usage: $0 [--uninstall|--check]" >&2; exit 2 ;;
    esac
done

if [ $uninstall = 1 ]; then
    for f in "$link" "$link2" "$menu" "$icon"; do
        if [ -L "$f" ] || [ -f "$f" ]; then
            [ $check = 1 ] || rm -f "$f"
            echo "removed $f"
        fi
    done
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
    fi
    exit 0
fi

[ -x "$bin" ] || {
    echo "no runnable notched-music next to this script — unpack the archive first" >&2
    exit 1
}

echo "program : $("$bin" --version)"
echo "binary  : $bin -> $link (also as $(basename "$link2"))"
echo "menu    : $menu"
echo "icon    : $icon"
if [ $check = 1 ]; then
    echo "(--check: nothing was changed)"
    exit 0
fi

mkdir -p "$HOME/.local/bin" "$HOME/.local/share/applications" \
         "$HOME/.local/share/icons/hicolor/scalable/apps"
ln -sf "$bin" "$link"
ln -sf "$bin" "$link2"
ln -sf "$svg" "$icon"
# The menu entry must start the binary by absolute path: a relative Exec only
# works for whoever happens to have this folder in PATH.
sed "s|^Exec=notched-music|Exec=$bin|" "$desktop" > "$menu"
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
fi

echo
echo "done.  Start it from your application menu, or with:"
echo "  $link"
case ":$PATH:" in
    *":$HOME/.local/bin:"*) ;;
    *) echo "(your PATH does not include ~/.local/bin yet)" ;;
esac
