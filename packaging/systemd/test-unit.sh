#!/usr/bin/env bash
# Runs fusenet under the [Service] settings of fusenet.service, as root, and downloads a post
# with it: the first run on an empty StateDirectory, SIGTERM, a start on a config that names a
# news server, a download over the real `fusenet-testserver`, SIGHUP, a `restart` request of the
# SABnzbd API, which exits 75 and which the unit's Restart= must bring back, a `shutdown` request,
# which exits 0 and must leave the service down, and a stop. A hardening option that the server
# cannot live under shows up as a unit that does not start or a job that does not finish. The unit runs as a transient service with a dynamic user, so the machine needs no
# `fusenet` user and no unit file. The script copies the binary to a directory of its own under /opt
# and removes that and the state directory it made.
#
# usage: sudo packaging/systemd/test-unit.sh [FUSENET [SERVE_EXAMPLE]]
#   FUSENET         the binary to run, default target/debug/fusenet
#   SERVE_EXAMPLE   the test news server, default target/debug/examples/serve
# needs: systemd, curl, jq, sha256sum, and both binaries built (cargo build -p fusenet-cli
#   -p fusenet-testserver --example serve).
set -uo pipefail

[ "$(id -u)" = 0 ] || { echo "run as root: sudo $0" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
target=${CARGO_TARGET_DIR:-$root/target}
fusenet=$(readlink -f "${1:-$target/debug/fusenet}")
news=$(readlink -f "${2:-$target/debug/examples/serve}")
unit=$here/fusenet.service
name=fusenet-unit-test-$$
state=/var/lib/private/$name
work=$(mktemp -d)
# The unit hides /home and /tmp from the process, so the binary runs from a copy in /opt.
bin=$(mktemp -d /opt/fusenet-unit-test.XXXXXX)
chmod 755 "$bin"
install -m 0755 "$fusenet" "$bin/fusenet"
failed=0
news_pid=

cleanup() {
  systemctl stop "$name" > /dev/null 2>&1
  [ -z "$news_pid" ] || kill "$news_pid" 2> /dev/null
  rm -rf "$state" "$work" "$bin"
}
trap cleanup EXIT

ok() { echo "PASS  $1"; }
bad() { echo "FAIL  $1"; failed=1; }
expect() {
  local what=$1
  shift
  if "$@" > /dev/null 2>&1; then ok "$what"; else bad "$what"; fi
}
eventually() { # seconds command...
  local end=$((SECONDS + $1))
  shift
  until "$@" || [ "$SECONDS" -ge "$end" ]; do sleep 0.3; done
  "$@"
}

# The [Service] lines that confine and equip the process, and the restart policy. What a real
# install decides (the user, the command) is replaced below.
props=()
in_service=0
while IFS= read -r line; do
  case "$line" in
    '[Service]') in_service=1; continue ;;
    '['*) in_service=0 ;;
  esac
  [ "$in_service" = 1 ] || continue
  case "$line" in
    ''|'#'*|ExecStart=*|ExecReload=*|User=*|Group=*|Type=*|StateDirectory=*) ;;
    *=*) props+=(-p "$line") ;;
  esac
done < "$unit"
echo "$((${#props[@]} / 2)) settings from $(basename "$unit"), run with a dynamic user"

port=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
"$news" --synthetic demo.bin:3000000 --nzb "$work/demo.nzb" --expected "$work/expected.sha256" \
  --user u --password p > "$work/news.out" 2>&1 &
news_pid=$!
for _ in $(seq 50); do grep -q '^listening ' "$work/news.out" && break; sleep 0.1; done
news_port=$(sed -n 's/^listening 127.0.0.1://p' "$work/news.out")

start() {
  systemd-run --quiet --collect --unit="$name" --service-type=simple \
    -p DynamicUser=yes -p "StateDirectory=$name" -p StateDirectoryMode=0700 \
    "${props[@]}" "$bin/fusenet" serve --config "/var/lib/$name/config.toml" --listen "127.0.0.1:$port"
}
answers() { [ "$(curl -s -m 2 "http://127.0.0.1:$port/ping")" = '{"status":"OK"}' ]; }
journal() { journalctl -u "$name" --no-pager -o cat; }

expect "the unit restarts a failed process" grep -qx 'Restart=on-failure' "$unit"
expect "the unit does not count exit 75, the code of a restart, as a success" \
  test -z "$(grep -E '^(SuccessExitStatus|RestartPreventExitStatus)=' "$unit")"
expect "the unit gives a stop 30 s or more" \
  test "$(sed -n 's/^TimeoutStopSec=\([0-9]*\)$/\1/p' "$unit")" -ge 30

start
expect "the unit starts under its hardening and answers /ping" eventually 20 answers
expect "the first run made config.toml in the StateDirectory, mode 0600" \
  test "$(stat -c %a "$state/config.toml" 2> /dev/null)" = 600
expect "the state directory is mode 0700" test "$(stat -c %a "$state")" = 700
expect "it warns of no low open-file limit (LimitNOFILE=65536 applies)" \
  test -z "$(journal | grep 'limit on open files is low')"
malloc_env() {
  tr '\0' '\n' < "/proc/$(systemctl show -p MainPID --value "$name")/environ" | grep '^MALLOC_' | sort
}
expect "the process has the unit's malloc variables" \
  test "$(malloc_env)" = "$(sed -n 's/^Environment=\(MALLOC_.*\)/\1/p' "$unit" | sort)"
systemctl stop "$name"
expect "SIGTERM stops it gracefully: it logs 'stopped'" sh -c "journalctl -u '$name' --no-pager -o cat | grep -q 'fusenet_server::serve: stopped'"

# A config that names the news server, and the folders under the state directory.
{
  printf 'work_dir = "/var/lib/%s/work"\n\n' "$name"
  cat "$state/config.toml"
  printf '\n[[server]]\nhost = "127.0.0.1"\nport = %s\ntls = false\nusername = "u"\npassword = "p"\nconnections = 4\n' "$news_port"
} > "$work/config.toml"
cat "$work/config.toml" > "$state/config.toml"
start
expect "it starts again on the edited config" eventually 20 answers
key=$(sed -n 's/^api_key = "\(.*\)"/\1/p' "$state/config.toml" | head -1)
curl -s -m 20 -F "name=@$work/demo.nzb" "http://127.0.0.1:$port/api?mode=addfile&cat=tv&output=json&apikey=$key" > /dev/null
completed() {
  curl -s -m 10 "http://127.0.0.1:$port/api?mode=history&output=json&apikey=$key" \
    | jq -e '[.history.slots[] | select(.status == "Completed")] | length == 1'
}
expect "a post downloads, completes and is moved to the complete folder" eventually 60 completed
got=$(find "$state/complete" -name demo.bin -exec sha256sum {} + 2> /dev/null | head -1 | cut -d' ' -f1)
expect "the file has the SHA-256 the news server was made from" test -n "$got" -a "$got" = "$(cut -d' ' -f1 "$work/expected.sha256")"
systemctl kill -s HUP "$name"
expect "SIGHUP (the unit's ExecReload) reloads the settings" \
  eventually 10 sh -c "journalctl -u '$name' --no-pager -o cat | grep -q 'SIGHUP: the settings were reloaded'"

main_pid() { systemctl show -p MainPID --value "$name"; }
first_pid=$(main_pid)
asked=$(curl -s -m 10 "http://127.0.0.1:$port/api?mode=restart&output=json&apikey=$key")
expect "a restart request is answered {\"status\":true}" test "$asked" = '{"status":true}'
restarted() { local now; now=$(main_pid); [ "$now" != 0 ] && [ "$now" != "$first_pid" ] && answers; }
expect "the unit starts the process again: a new main process answers /ping" eventually 40 restarted
expect "the journal shows the exit 75 that asked for it" \
  sh -c "journalctl -u '$name' --no-pager -o cat | grep -q 'status=75'"
expect "systemd counted one restart" test "$(systemctl show -p NRestarts --value "$name")" = 1
expect "the finished job is still in history after the restart" eventually 20 completed

asked=$(curl -s -m 10 "http://127.0.0.1:$port/api?mode=shutdown&output=json&apikey=$key")
expect "a shutdown request is answered {\"status\":true}" test "$asked" = '{"status":true}'
stopped() { [ "$(systemctl is-active "$name")" = inactive ]; }
expect "the process ends and the unit is inactive" eventually 20 stopped
sleep 8
expect "no restart follows a shutdown (exit 0), after the 5 s RestartSec" stopped
expect "the port is closed" test "$(curl -s -m 2 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/ping")" = 000

systemctl stop "$name"
expect "the unit ended with no failure" test "$(systemctl show -p Result --value "$name" 2> /dev/null || echo success)" != exit-code

if [ "$failed" = 0 ]; then echo "RESULT: pass"; else echo "RESULT: FAIL"; journal | tail -30; fi
exit "$failed"
