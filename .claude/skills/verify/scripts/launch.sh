#!/usr/bin/env bash
# Builds fusenet and the test server, makes a fresh run directory under the evidence
# directory, and starts one test server on it. Prints RUN=<dir> when the server is up.
#
# usage: scripts/launch.sh [serve options]      (see `serve --help` text below)
#   PAYLOAD="a.bin:300000 b.bin:150000"   files to serve, name:bytes of random data
#   serve options: --tls --slow BYTES_PER_SEC --missing ID --auth-fail --part-size BYTES
set -euo pipefail
. "$(dirname "$0")/common.sh"

cd "$ROOT"
cargo build -p fusenet-cli
cargo build -p fusenet-testserver --example serve

RUN=$EVIDENCE/run-$(date +%Y%m%d-%H%M%S)-$$
mkdir -p "$RUN/payload" "$RUN/work" "$RUN/out" "$RUN/evidence"

for spec in ${PAYLOAD:-a.bin:300000 b.bin:150000 c.bin:12345}; do
  head -c "${spec#*:}" /dev/urandom > "$RUN/payload/${spec%%:*}"
done
(cd "$RUN/payload" && shasum -a 256 -- *) > "$RUN/expected.sha256"

tls=0
case " $* " in *" --tls "*) tls=1 ;; esac

nohup "$SERVE" --dir "$RUN/payload" --nzb "$RUN/post.nzb" --stats-file "$RUN/stats" \
  --user "$USER_NAME" --password "$USER_PASSWORD" "$@" \
  > "$RUN/server.out" 2> "$RUN/server.err" &
echo $! > "$RUN/server.pid"
disown

for _ in $(seq 100); do
  grep -q '^listening ' "$RUN/server.out" && break
  kill -0 "$(cat "$RUN/server.pid")" 2> /dev/null || { cat "$RUN/server.err" >&2; exit 1; }
  sleep 0.1
done
port=$(sed -n 's/^listening .*:\([0-9]*\)$/\1/p' "$RUN/server.out")
[ -n "$port" ] || { echo "server never reported its address" >&2; exit 1; }

{
  echo "work_dir = \"$RUN/work\""
  echo
  echo "[[server]]"
  echo 'host = "127.0.0.1"'
  echo "port = $port"
  echo "tls = $([ "$tls" = 1 ] && echo true || echo false)"
  echo "username = \"$USER_NAME\""
  echo "password = \"$USER_PASSWORD\""
  echo "connections = 4"
  if [ "$tls" = 1 ]; then echo "ca_file = \"$CA\""; fi
} > "$RUN/config.toml"
chmod 600 "$RUN/config.toml"

cat > "$RUN/env.sh" <<ENV
export RUN="$RUN"
export FUSENET="$FUSENET"
export PORT=$port
export TLS=$tls
export CONFIG="$RUN/config.toml"
export NZB="$RUN/post.nzb"
ENV
ln -sfn "$RUN" "$EVIDENCE/latest"
echo "RUN=$RUN"
