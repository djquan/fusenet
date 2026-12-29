#!/usr/bin/env bash
# Starts the demo of this checkout: `fusenet serve` on fw13's tailnet address, port 8099, with the fake
# news server, indexers, TVmaze, TMDB and Pushover of fusenet-testserver behind it, and demo content in
# them (scripts/demo/seed.py). Each process is a transient user unit (fusenet-demo-news, -indexer, ...:
# PARTS in common.sh), so the demo outlives this shell; their logs are in
# `journalctl --user -u 'fusenet-demo-*'`. A second run stops the units of the first. common.sh names
# the variables that move the demo somewhere else, beside another.
#
#   ~/fusenet-demo/bin/<commit>/   the release binaries the units run, copied out of target/
#   ~/fusenet-demo/state/          catalog/ (the fakes' content), web/ (config.toml, the database, the
#                                  log), work/, complete/, library/, films/ and phone.jsonl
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
TMDB_KEY=00112233445566778899aabbccddeeff
PUSHOVER_TOKEN=ademoapptoken00000000000000000
PUSHOVER_USER=udemouserkey000000000000000000
# The example host keeps the machine's name out of screenshots. Its scheme
# determines whether the session cookie is Secure, so it must match the demo.
PUBLIC_URL=http://fusenet.example

cd "$ROOT"
cargo build --release -p fusenet-cli
cargo build --release -p fusenet-testserver --examples

"$here/down.sh" > /dev/null
# Check before replacing the seed data. Bind both ports on the actual interface
# so a service on a different address does not prevent the demo from starting.
python3 -I - "$LISTEN_IP" "$PORT" "$PHONE_PORT" <<'PYPORT'
import socket
import sys

for port in sys.argv[2:]:
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            listener.bind((sys.argv[1], int(port)))
            listener.listen()
        except OSError as error:
            sys.exit(f"Cannot use demo port {port} ({error}). Choose another FUSENET_DEMO_PORT.")
PYPORT
BIN=$DEMO_HOME/bin/$version
mkdir -p "$BIN"
install -m 755 "$TARGET/release/fusenet" "$BIN/fusenet"
for example in serve serve-indexer serve-tvmaze serve-tmdb serve-pushover; do
  install -m 755 "$TARGET/release/examples/$example" "$BIN/$example"
done

web=$STATE/web
kept_keys=
kept_categories=
indexer2_on=false
if [ "$keep" = 1 ] && [ -f "$web/config.toml" ]; then
  kept_keys=$(awk '/^\[/ { table = $0 } table == "[web]" && /^(api_key|nzb_key|feed_key|prowlarr_api_key|calendar_key) = /' "$web/config.toml")
  # fusenet adds tv, movies and music to a new database only.
  kept_categories=$(awk '/^\[/ { on = $0 == "[[category]]" } on' "$web/config.toml")
  indexer2_on=true
else
  rm -rf "$STATE"
fi
mkdir -p "$STATE/catalog" "$STATE/work" "$STATE/complete" "$STATE/library" "$STATE/films" "$web"
chmod 700 "$web"
echo "$version" > "$STATE/version"
install -m 644 "$here/phone.py" "$BIN/phone.py"
now=$(date +%s)

# start PART [systemd-run options] COMMAND...: runs COMMAND as the unit of PART. Its stdout, which is
# where a fake says `listening ADDR`, goes to $STATE/PART.out; its stderr to the journal.
start() {
  local part=$1
  shift
  # A kept state has the address of the run before, which port_of would take for this one's.
  rm -f "$STATE/$part.out"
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

files=()
while IFS= read -r file; do files+=(--synthetic "$file"); done < <(python3 -I "$here/seed.py" files --now "$now")
start news "$BIN/serve" "${files[@]}" --nzb "$STATE/catalog/post.nzb" \
  --user "$NEWS_USER" --password "$NEWS_PASSWORD" --slow 75000
news_port=$(port_of news)
python3 -I "$here/seed.py" catalogs --now "$now" --nzb "$STATE/catalog/post.nzb" --out "$STATE/catalog"
for part in indexer indexer2; do
  start "$part" "$BIN/serve-indexer" --catalog "$STATE/catalog/$part.json" --api-key "$INDEXER_KEY"
done
indexer_port=$(port_of indexer)
indexer2_port=$(port_of indexer2)
start tvmaze "$BIN/serve-tvmaze" --catalog "$STATE/catalog/tvmaze.json"
tvmaze_port=$(port_of tvmaze)
start tmdb "$BIN/serve-tmdb" --catalog "$STATE/catalog/tmdb.json" --api-key "$TMDB_KEY"
tmdb_port=$(port_of tmdb)
start pushover "$BIN/serve-pushover" --app-token "$PUSHOVER_TOKEN" --user-key "$PUSHOVER_USER" --messages-file "$MESSAGES"
pushover_port=$(port_of pushover)
start phone python3 -I "$BIN/phone.py" "$LISTEN_IP" "$PHONE_PORT" "$MESSAGES"

# indexer ID NAME PORT ENABLED
indexer() {
  echo
  echo "[[indexer]]"
  echo "id = $1"
  echo "name = \"$2\""
  echo "url = \"http://127.0.0.1:$3\""
  echo "api_key = \"$INDEXER_KEY\""
  echo "allow_private = true"
  echo "enabled = $4"
}
# destination NAME USER_KEY KINDS
destination() {
  echo
  echo "[[notify]]"
  echo "name = \"$1\""
  echo 'kind = "pushover"'
  echo "user_key = \"$2\""
  echo "app_token = \"$PUSHOVER_TOKEN\""
  echo "events = [$3]"
}

{
  echo "work_dir = \"$STATE/work\""
  echo
  echo "[web]"
  echo "listen = \"$LISTEN_IP:$PORT\""
  echo "public_url = \"$PUBLIC_URL\""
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
  echo "[movies]"
  echo "metadata_url = \"http://127.0.0.1:$tmdb_port\""
  echo "api_key = \"$TMDB_KEY\""
  echo
  echo "[pushover]"
  echo "url = \"http://127.0.0.1:$pushover_port\""
  echo
  # The series category's folder is the library the episodes are filed in, and the films category's
  # the one of the films.
  if [ -n "$kept_categories" ]; then
    echo "$kept_categories"
  else
    printf '[[category]]\nname = "%s"\ndir = "%s"\n\n' series "$STATE/library" films "$STATE/films"
  fi
  echo
  echo "[[server]]"
  echo 'name = "Demo News"'
  echo 'host = "127.0.0.1"'
  echo "port = $news_port"
  echo "tls = false"
  echo "username = \"$NEWS_USER\""
  echo "password = \"$NEWS_PASSWORD\""
  echo "connections = 8"
  indexer 1 "Demo Indexer" "$indexer_port" true
  # Off until the first copies are in the library, so that what it has is better than what is there.
  indexer 2 "Second Indexer" "$indexer2_port" "$indexer2_on"
  destination Phone "$PUSHOVER_USER" '"episode", "movie", "failed", "stopped", "attention"'
  # Its user key is the token of the application, which Pushover refuses.
  destination Tablet "$PUSHOVER_TOKEN" '"episode"'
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

if ! owns_port web "$PORT" || ! owns_port phone "$PHONE_PORT"; then
  echo "the demo does not own both ports. Check FUSENET_DEMO_PORT." >&2
  exit 1
fi

if [ "$keep" = 0 ]; then
  # What a person would do, signed in as a browser is: the session cookie, the page's token and its origin.
  cookie=$(sign_in "$local_url" "$PASSWORD")
  [ -n "$cookie" ] || { echo "the demo password did not sign in" >&2; exit 1; }
  page() { curl -s -m 60 -b "fusenet_session=$cookie" "$local_url$1"; }
  token=$(page /series | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1)
  # post PATH [FIELD=VALUE...]: presses the button of PATH, and prints the path it leads to.
  post() {
    local path=$1 fields=(--data-urlencode "csrf=$token") field answer
    shift
    for field in "$@"; do fields+=(--data-urlencode "$field"); done
    answer=$(curl -s -m 60 -o /dev/null -w '%{http_code} %{redirect_url}' -b "fusenet_session=$cookie" \
      -H "Origin: $local_url" "${fields[@]}" "$local_url$path")
    [ "${answer%% *}" = 303 ] || { echo "$path answered $answer" >&2; return 1; }
    answer=${answer#* "$local_url"}
    echo "${answer%%[?#]*}"
  }
  # soon N PATTERN: waits until the state holds N files of the PATTERN.
  soon() { wait_until 90 holds "$@" || { echo "the demo has no $1 files of $2 after 90 seconds" >&2; exit 1; }; }

  # What is better than the indexers have yet: a show and a film, wanted at 1080p or lower.
  clerks=$(post /series/add/3105 resolution=1080p monitor=none)
  post "$clerks/resolution" resolution=1080p upgrade=1 > /dev/null
  post "$clerks/season/1/monitor" > /dev/null
  post "$clerks/season/1/search" > /dev/null
  moons=$(post /movies/add/99000002 resolution=1080p upgrade=1)
  # The other shows and films.
  for show in 3101 3106 3107; do
    post "/series/add/$show" resolution=1080p monitor=all > /dev/null
  done
  for film in 99000006 99000003 99000004 99000005 99000007; do
    post "/movies/add/$film" resolution=1080p > /dev/null
  done

  # The second indexer has their 1080p.
  soon 4 'library/The Tidewater Clerks*[[]720p*.mkv'
  soon 1 'films/Eleven Tin Moons*[[]720p*.mkv'
  post /settings/indexers/2/enable > /dev/null
  post "$clerks/season/1/search" > /dev/null
  post "$moons/search" > /dev/null
  soon 4 'library/The Tidewater Clerks*[[]1080p*.mkv'
  soon 4 'library/.fusenet/replaced/*[[]720p*.mkv'
  # The first episode's copy is no good: Replace gets another.
  post "$(page "$clerks" | grep -o "$clerks/episode/[0-9]*/replace" | head -1)" > /dev/null

  # What arrived last heads Home: two season packs and a film.
  post /series/add/3102 resolution=1080p monitor=all > /dev/null
  post /movies/add/99000001 resolution=1080p > /dev/null

  # A film in the history, an album that waits in the queue, paused, and a film that takes all night,
  # which gives way to whatever else is added.
  key=$(awk '/^\[/ { table = $0 } table == "[web]" && /^api_key = / { gsub(/^[^"]*"|"$/, ""); print }' "$web/config.toml")
  add() { # NZB CATEGORY [PRIORITY]
    curl -s -m 60 -H "X-Api-Key: $key" -F "name=@$STATE/catalog/nzb/$1.nzb;filename=$1.nzb;type=application/x-nzb" \
      "$local_url/api?mode=addfile&cat=$2${3:+&priority=$3}&output=json" | grep -q '"status":true' ||
      { echo "adding $1 to the queue failed" >&2; exit 1; }
  }
  add The.Long.Field.2021.720p.WEB-DL-LOST movies
  add Paper.Lanterns.2019.1080p.BluRay.x264-FUSE movies
  add Marrow.Bay-Low.Tide-2022-FLAC-FUSE music -2
  add The.Winter.Archive.2022.2160p.UHD.BluRay.REMUX.HEVC-FUSE movies -1
fi

cat <<DONE

fusenet demo $version is up.
  open      $URL
  password  $PASSWORD
  phone     $PHONE_URL (what a phone was sent)
  status    scripts/demo/status.sh
  logs      journalctl --user -u '$UNITS-*'
  stop      scripts/demo/down.sh (--wipe also removes $STATE)
DONE
