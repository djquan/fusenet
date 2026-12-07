#!/bin/sh
# Checks the download gate model with TLC and draws its chart, through the statechart skill's
# command. Run from any directory; the results go to a new folder under $TMPDIR.
#   STATECHART=<pstack>/skills/statechart/scripts/statechart docs/web-server/models/gate/check.sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
statechart=${STATECHART:?set STATECHART to the statechart skill command}
out=$(mktemp -d "${TMPDIR:-/tmp}/gate-check.XXXXXX")
"$statechart" "$here/DownloadGate.tla" --config "$here/DownloadGate.cfg" --out "$out/safety"
"$statechart" "$here/DownloadGate.tla" --config "$here/Fair.cfg" --out "$out/fair"
"$statechart" "$here/DownloadGate.tla" --config "$here/Dispatcher.cfg" --out "$out/dispatcher"
"$statechart" "$here/DownloadGate.tla" --config "$here/Chart.cfg" --view "$here/view.ts" --out "$out/chart"
echo "Reports in $out; the chart is $out/chart/chart.mmd"
