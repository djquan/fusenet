#!/usr/bin/env bash
# Journey: TLS with a custom CA (feature: tls). Needs a run launched with:
#   scripts/launch.sh --tls
# Runs the clean download over TLS, then the same job with the CA left out of the config.
# Writes evidence/tls/ in the run directory.
#
# usage: scripts/tls.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin tls
expect "this run was launched with --tls" test "$TLS" = 1
expect "the config trusts the fixture CA through ca_file" grep -q "^ca_file = \"$CA\"" "$CONFIG"

"$here/clean-download.sh" "$RUN" > "$RUN/evidence/tls-clean-download.txt" 2>&1
expect "the clean download over TLS passes every check (evidence/tls-clean-download.txt)" test $? -eq 0

grep -v '^ca_file' "$CONFIG" > "$RUN/no-ca.toml"
chmod 600 "$RUN/no-ca.toml"
"$here/reset.sh" "$RUN"
"$here/capture.sh" tls-without-ca -- "$FUSENET" download --json --config "$RUN/no-ca.toml" -o "$RUN/out" "$NZB" > /dev/null
d=$RUN/evidence/tls-without-ca
expect "without ca_file the client refuses the certificate: exit 3" test "$(cat "$d/exit-code.txt")" = 3
expect "the failure names the TLS handshake and server_failure" \
  jq -es '.[-1] | .error == "server_failure" and (.message | test("TLS handshake"))' "$d/stdout.txt"
expect "nothing was written to the output directory" test ! -e "$RUN/out/post"
"$here/reset.sh" "$RUN"
finish
