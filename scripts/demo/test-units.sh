#!/usr/bin/env bash
# Exercise down.sh with transient services, including a second demo with a longer name.
# Run on the demo host with bash scripts/demo/test-units.sh.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export FUSENET_DEMO_UNITS="fusenet-unit-test-$$-$RANDOM"
ours="$FUSENET_DEMO_UNITS-news.service"
other="$FUSENET_DEMO_UNITS-second-news.service"

start() {
  systemd-run --user --quiet --collect --unit="$1" -p RuntimeMaxSec=300 sleep infinity
}
start "$ours"
trap 'systemctl --user stop "$ours" 2>/dev/null || true' EXIT
start "$other"
trap 'systemctl --user stop "$ours" "$other" 2>/dev/null || true' EXIT
systemctl --user is-active --quiet "$ours"
systemctl --user is-active --quiet "$other"
"$here/down.sh"
if systemctl --user is-active --quiet "$ours"; then
  echo "the demo's news server is still running" >&2
  exit 1
fi
if ! systemctl --user is-active --quiet "$other"; then
  echo "stopping the demo stopped the second demo too" >&2
  exit 1
fi
