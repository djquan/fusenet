#!/usr/bin/env bash
# Lists the units of the demo with their state, and the URL to open.
#
# usage: scripts/demo/status.sh
set -euo pipefail
. "$(dirname "$0")/common.sh"

for part in $PARTS; do
  unit=$(unit_of "$part")
  printf '%-30s %s\n' "$unit" "$(systemctl --user is-active "$unit" 2> /dev/null || true)"
done
if [ -f "$STATE/version" ]; then echo "build: $(cat "$STATE/version")"; fi
echo "open: $URL (password $PASSWORD)"
echo "phone: $PHONE_URL (what a phone was sent)"
