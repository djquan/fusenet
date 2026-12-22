#!/usr/bin/env bash
# Runs a command with TMPDIR on a filesystem like Unraid's user shares (share-fs.c), then takes it down.
# With SHARE_FS_AT the filesystem is mounted there, as over target/tmp, where the integration tests
# keep what they make.
#
#   scripts/share-fs/run.sh [nolink|nodirsync|newino|oneino|shadow|nocase|renames|quota|full=BYTES]... -- COMMAND...
#   scripts/share-fs/run.sh nolink -- cargo test -p fusenet --lib
#
# It needs fusermount3, a C compiler and the headers of libfuse 3 (Debian: libfuse3-dev). FUSE_CFLAGS
# and FUSE_LIBS say where they are when pkg-config does not know.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
options=()
while [[ $# -gt 0 && $1 != -- ]]; do
    options+=("$1")
    shift
done
[[ $# -gt 1 ]] || { sed -n '2,11p' "$0"; exit 2; }
shift

cflags=${FUSE_CFLAGS:-$(pkg-config --cflags fuse3)}
libs=${FUSE_LIBS:-$(pkg-config --libs fuse3)}
base=$(mktemp -d "${SHARE_FS_BASE:-$HOME}/share-fs.XXXXXX")
mkdir "$base"/{mount,disk1,disk2,disk3}
at=${SHARE_FS_AT:-$base/mount}
# shellcheck disable=SC2086
cc -O1 -Wall -Wextra -D_FILE_OFFSET_BITS=64 $cflags -o "$base/share-fs" "$here/share-fs.c" $libs

"$base/share-fs" "$at" "$base/disk1" "$base/disk2" "$base/disk3" -- "${options[@]}" &
served=$!
finish() {
    fusermount3 -uz "$at" || true
    wait "$served" || true
    rm -rf "$base"
}
trap finish EXIT
for _ in $(seq 100); do
    mountpoint -q "$at" && break
    sleep 0.05
done
mountpoint -q "$at"
mkdir "$at/tmp"
SHARE_FS_PID=$served TMPDIR="$at/tmp" "$@"
