#!/usr/bin/env bash
# Builds fusenet and the test server, makes a fresh run directory under the evidence
# directory, and starts one test server on it. Prints RUN=<dir> when the server is up.
#
# usage: scripts/launch.sh [--backup] [serve options]
#   PAYLOAD="a.bin:300000 b.bin:150000"   files to serve, name:bytes of random data
#   serve options: --tls --slow BYTES_PER_SEC --missing ID --auth-fail --part-size BYTES
#   --backup   also start a second server with the same files and no faults, and list it in
#              the config as a priority 1 server; the faults above apply to the first server only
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

# --backup is ours; everything else goes to the first server. An empty array is expanded the
# way that works in bash 3.2 as well.
backup=0
serve_args=()
part_size=()
while [ $# -gt 0 ]; do
  case $1 in
    --backup) backup=1 ;;
    --part-size) part_size=(--part-size "$2"); serve_args+=("$1" "$2"); shift ;;
    *) serve_args+=("$1") ;;
  esac
  shift
done

nohup "$SERVE" --dir "$RUN/payload" --nzb "$RUN/post.nzb" --stats-file "$RUN/stats" \
  --user "$USER_NAME" --password "$USER_PASSWORD" ${serve_args[@]+"${serve_args[@]}"} \
  > "$RUN/server.out" 2> "$RUN/server.err" &
echo $! > "$RUN/server.pid"
disown

wait_listening() { # output file, error file, pid file -> prints the port
  for _ in $(seq 100); do
    grep -q '^listening ' "$1" && break
    kill -0 "$(cat "$3")" 2> /dev/null || { cat "$2" >&2; return 1; }
    sleep 0.1
  done
  sed -n 's/^listening .*:\([0-9]*\)$/\1/p' "$1"
}
port=$(wait_listening "$RUN/server.out" "$RUN/server.err" "$RUN/server.pid") || exit 1
[ -n "$port" ] || { echo "server never reported its address" >&2; exit 1; }

backup_port=0
if [ "$backup" = 1 ]; then
  nohup "$SERVE" --dir "$RUN/payload" --nzb "$RUN/backup.nzb" --stats-file "$RUN/backup-stats" \
    --user "$USER_NAME" --password "$USER_PASSWORD" ${part_size[@]+"${part_size[@]}"} \
    > "$RUN/backup.out" 2> "$RUN/backup.err" &
  echo $! > "$RUN/backup.pid"
  disown
  backup_port=$(wait_listening "$RUN/backup.out" "$RUN/backup.err" "$RUN/backup.pid") || exit 1
  [ -n "$backup_port" ] || { echo "backup never reported its address" >&2; exit 1; }
fi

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
  if [ "$backup" = 1 ]; then
    echo
    echo "[[server]]"
    echo 'host = "127.0.0.1"'
    echo "port = $backup_port"
    echo "tls = false"
    echo "username = \"$USER_NAME\""
    echo "password = \"$USER_PASSWORD\""
    echo "connections = 4"
    echo "priority = 1"
  fi
} > "$RUN/config.toml"
chmod 600 "$RUN/config.toml"

cat > "$RUN/env.sh" <<ENV
export RUN="$RUN"
export FUSENET="$FUSENET"
export PORT=$port
export BACKUP_PORT=$backup_port
export TLS=$tls
export CONFIG="$RUN/config.toml"
export NZB="$RUN/post.nzb"
ENV
ln -sfn "$RUN" "$EVIDENCE/latest"
echo "RUN=$RUN"
