#!/usr/bin/env bash
# Starts the demo of this checkout: `fusenet serve` on fw13's tailnet address, port 8099, with the fake news server,
# indexer and TVmaze of fusenet-testserver behind it, and demo content in them (scripts/demo/seed.py).
# Each process is a transient user unit (fusenet-demo-news, -indexer, -tvmaze, -web), so the demo
# outlives this shell; their logs are in `journalctl --user -u 'fusenet-demo-*'`. A second run stops
# the units of the first.
#
#   ~/fusenet-demo/bin/<commit>/   the release binaries the units run, copied out of target/
#   ~/fusenet-demo/state/          payload/ and catalog/ (the fakes' content), web/ (config.toml,
#                                  the database, the log), work/, complete/ and library/
#
# usage: scripts/demo/up.sh [--keep]
#   --keep   keep the state of the last run (its database, downloads and library) instead of
#            starting from nothing; the fakes and their content are made again either way
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/common.sh"

keep=0
case ${1:-} in
  --keep) keep=1 ;;
  "") ;;
  *) echo "usage: $0 [--keep]" >&2; exit 2 ;;
esac

ROOT=$(git -C "$here" rev-parse --show-toplevel)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
version=$(git -C "$ROOT" rev-parse --short HEAD)
if [ -n "$(git -C "$ROOT" status --porcelain)" ]; then version=$version-dirty; fi
NEWS_USER=demo
NEWS_PASSWORD=demo-news-password
INDEXER_KEY=demo-indexer-key-0123456789abcdef

cd "$ROOT"
cargo build --release -p fusenet-cli
cargo build --release -p fusenet-testserver --example serve --example serve-indexer --example serve-tvmaze

"$here/down.sh" > /dev/null
BIN=$DEMO_HOME/bin/$version
mkdir -p "$BIN"
install -m 755 "$TARGET/release/fusenet" "$BIN/fusenet"
for example in serve serve-indexer serve-tvmaze; do
  install -m 755 "$TARGET/release/examples/$example" "$BIN/$example"
done

web=$STATE/web
kept_keys=
if [ "$keep" = 1 ] && [ -f "$web/config.toml" ]; then
  kept_keys=$(awk '/^\[/ { table = $0 } table == "[web]" && /^(api_key|nzb_key|feed_key|prowlarr_api_key) = /' "$web/config.toml")
else
  rm -rf "$STATE"
fi
mkdir -p "$STATE/catalog" "$STATE/work" "$STATE/complete" "$STATE/library" "$web"
chmod 700 "$web"
echo "$version" > "$STATE/version"
python3 -I "$here/seed.py" payload "$STATE/payload"

# start PART [systemd-run options] COMMAND...: runs COMMAND as the unit of PART. Its stdout, which is
# where a fake says `listening ADDR`, goes to $STATE/PART.out; its stderr to the journal.
start() {
  local part=$1
  shift
  systemd-run --user --quiet --collect --unit="$(unit_of "$part")" \
    -p WorkingDirectory="$STATE" -p StandardOutput="truncate:$STATE/$part.out" -p StandardError=journal \
    "$@"
}

# port_of PART: waits for the fake to say where it listens, and prints the port.
port_of() {
  local part=$1 unit
  unit=$(unit_of "$1")
  for _ in $(seq 100); do
    if grep -q '^listening ' "$STATE/$part.out" 2> /dev/null; then
      sed -n 's/^listening .*:\([0-9]*\)$/\1/p' "$STATE/$part.out"
      return 0
    fi
    systemctl --user is-active --quiet "$unit" || break
    sleep 0.1
  done
  echo "$unit did not start:" >&2
  journalctl --user -u "$unit" -n 20 --no-pager >&2 || true
  return 1
}

start news "$BIN/serve" --dir "$STATE/payload" --nzb "$STATE/catalog/post.nzb" \
  --user "$NEWS_USER" --password "$NEWS_PASSWORD" --slow 250000
news_port=$(port_of news)
python3 -I "$here/seed.py" catalogs --nzb "$STATE/catalog/post.nzb" --out "$STATE/catalog"
start indexer "$BIN/serve-indexer" --catalog "$STATE/catalog/indexer.json" --api-key "$INDEXER_KEY"
indexer_port=$(port_of indexer)
start tvmaze "$BIN/serve-tvmaze" --catalog "$STATE/catalog/tvmaze.json"
tvmaze_port=$(port_of tvmaze)

{
  echo "work_dir = \"$STATE/work\""
  echo
  echo "[web]"
  echo "listen = \"$LISTEN_IP:$PORT\""
  echo "allowed_hosts = [\"${LISTEN_NAME%%.*}\", \"$LISTEN_NAME\", \"$LISTEN_IP\", \"localhost\", \"127.0.0.1\"]"
  # The hash of the demo's password, in the form fusenet stores it. `fusenet auth set-password`
  # takes 8 characters at least, and the demo's password is shorter.
  echo "password_hash = \"$(python3 -I "$here/seed.py" password-hash "$PASSWORD")\""
  if [ -n "$kept_keys" ]; then echo "$kept_keys"; fi
  echo
  echo "[downloads]"
  echo "complete_dir = \"$STATE/complete\""
  echo
  echo "[series]"
  echo "metadata_url = \"http://127.0.0.1:$tvmaze_port\""
  echo
  # The series category's folder is the library the episodes are filed in.
  echo "[[category]]"
  echo 'name = "series"'
  echo "dir = \"$STATE/library\""
  echo
  echo "[[server]]"
  echo 'host = "127.0.0.1"'
  echo "port = $news_port"
  echo "tls = false"
  echo "username = \"$NEWS_USER\""
  echo "password = \"$NEWS_PASSWORD\""
  echo "connections = 4"
  echo
  echo "[[indexer]]"
  echo "id = 1"
  echo 'name = "Demo Indexer"'
  echo "url = \"http://127.0.0.1:$indexer_port\""
  echo "api_key = \"$INDEXER_KEY\""
  echo "allow_private = true"
} > "$web/config.toml"
chmod 600 "$web/config.toml"

start web -p Restart=on-failure -p LimitNOFILE=65536 "$BIN/fusenet" serve --config "$web/config.toml"
local_url=http://$LISTEN_IP:$PORT
for _ in $(seq 200); do
  curl -fs -m 2 "$local_url/ping" > /dev/null 2>&1 && break
  sleep 0.1
done
if ! curl -fs -m 2 "$local_url/ping" > /dev/null; then
  echo "fusenet serve did not answer on port $PORT:" >&2
  journalctl --user -u "$(unit_of web)" -n 30 --no-pager >&2 || true
  exit 1
fi

if [ "$keep" = 0 ]; then
  # Two shows to watch, signed in as a browser is: the session cookie, the page's token and its origin.
  cookie=$(curl -si -m 20 -H "Origin: $local_url" --data-urlencode "password=$PASSWORD" "$local_url/login" |
    sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
  [ -n "$cookie" ] || { echo "the demo password did not sign in" >&2; exit 1; }
  token=$(curl -s -m 20 -b "fusenet_session=$cookie" "$local_url/series" |
    sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1)
  for show in 3101 3102; do
    answer=$(curl -s -m 60 -o /dev/null -w '%{http_code}' -b "fusenet_session=$cookie" -H "Origin: $local_url" \
      --data-urlencode "csrf=$token" --data-urlencode resolution=1080p --data-urlencode monitor=all \
      "$local_url/series/add/$show")
    [ "$answer" = 303 ] || { echo "adding the show $show answered $answer" >&2; exit 1; }
  done

  # A film that downloads into the history, and an album that waits in the queue, paused.
  key=$(awk '/^\[/ { table = $0 } table == "[web]" && /^api_key = / { gsub(/^[^"]*"|"$/, ""); print }' "$web/config.toml")
  add() { # NZB CATEGORY [PRIORITY]
    curl -s -m 20 -H "X-Api-Key: $key" -F "name=@$STATE/catalog/nzb/$1.nzb;filename=$1.nzb;type=application/x-nzb" \
      "$local_url/api?mode=addfile&cat=$2${3:+&priority=$3}&output=json" | grep -q '"status":true' ||
      { echo "adding $1 to the queue failed" >&2; exit 1; }
  }
  add Paper.Lanterns.2019.1080p.BluRay.x264-FUSE movies
  add Marrow.Bay-Low.Tide-2022-FLAC-FUSE music -2
fi

cat <<DONE

fusenet demo $version is up.
  open      $URL
  password  $PASSWORD
  status    scripts/demo/status.sh
  logs      journalctl --user -u 'fusenet-demo-*'
  stop      scripts/demo/down.sh (--wipe also removes $STATE)
DONE
