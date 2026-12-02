#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# AppRun for the AppDir: the AppImage mounts itself somewhere read-only, so
# the binary is started from there and keeps writing its settings to the user's
# configuration folder.  Plain /bin/sh: the body needs nothing beyond it, and a
# minimal system is not guaranteed to have bash.
here="$(dirname "$(readlink -f "$0")")"
exec "$here/usr/bin/notched-music" "$@"
