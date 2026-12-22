#!/usr/bin/env bash
# Stops every unit of the demo. --wipe also removes its state (the database, the downloads, the
# library). The binaries under ~/fusenet-demo/bin stay.
#
# usage: scripts/demo/down.sh [--wipe]
set -euo pipefail
. "$(dirname "$0")/common.sh"

wipe=0
case ${1:-} in
  --wipe) wipe=1 ;;
  "") ;;
  *) echo "usage: $0 [--wipe]" >&2; exit 2 ;;
esac

# fusenet stops first, or it sees its news server go and tells the phone of it.
systemctl --user stop "$(unit_of web)" 2> /dev/null || true
for unit in $(known_units); do
  systemctl --user stop "$unit" 2> /dev/null || true
  systemctl --user reset-failed "$unit" 2> /dev/null || true
done
left=$(known_units)
if [ -n "$left" ]; then
  echo "still known to systemd: $left" >&2
  exit 1
fi
if [ "$wipe" = 1 ]; then rm -rf "$STATE"; fi
echo "the demo is stopped"
