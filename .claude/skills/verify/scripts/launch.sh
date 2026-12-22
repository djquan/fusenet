#!/usr/bin/env bash
# Builds fusenet and the test server, makes a fresh run directory under the evidence
# directory, and starts one test server on it. Prints RUN=<dir> when the server is up.
#
# usage: scripts/launch.sh [--backup] [serve options]
#   PAYLOAD="a.bin:300000 b.bin:150000"   files to serve, name:bytes of random data. A name that
#                                         ends in .7z or .zip is a real archive (stored, made with
#                                         7z or zip from that much random data), and one that starts
#                                         with locked. is password protected
#   FIXTURE=dod2-repair                   serve the files of fixtures/e2e/<case>/ instead (PAR2 files,
#                                         RAR volumes, obfuscated names), with that case's hashes as the
#                                         expected output. Articles are 10000 bytes unless --part-size
#                                         says otherwise. PAYLOAD then adds random files to the case.
#   ALSO_FIXTURE=dod9-rar5-compressed     with FIXTURE, also serve that case's RAR volumes, renamed from
#                                         archive.* to subs.* and without its PAR2 files, so the post
#                                         has a second RAR set; its expected files join the first's
#   serve options: --tls --slow BYTES_PER_SEC --latency-ms MS --missing ID --auth-fail
#                  --part-size BYTES
#   --backup   also start a second server with the same files and no faults, and list it in
#              the config as a priority 1 server; the faults above apply to the first server only
#   --serve    also start `fusenet serve` on a free loopback port with no config file, so it makes
#              its own on a first run (plan.md "First run"): $RUN/web/ is its data directory, which
#              it makes, and $RUN/web.out (the setup token) and $RUN/web.err are its output. The test server is the news server
#              the journeys give it through /setup.
#   --serve-news
#              with --serve: write $RUN/web/config.toml first, with the test server as its one news
#              server and its work and complete folders at $RUN/web-work and $RUN/web-complete, so the
#              server downloads from the start. `fusenet serve` adds the keys and the categories itself.
#   --serve-indexer
#              with --serve and --serve-news: also start the fake Newznab indexer
#              (crates/fusenet-testserver/examples/serve-indexer.rs) on a free loopback port, with
#              8 episodes of Show that each download this run's post, and list it in
#              $RUN/web/config.toml as indexer 3 ("Fake", allow_private, grab_limit = 3).
#              $RUN/indexer.faults is its faults file (an empty file means none; write
#              `--takedown tvdb81189s1e2:404` or `--rate-limit 60` to it while it runs) and
#              $RUN/indexer.requests has a line for each request it gets.
#   --serve-tvmaze
#              with --serve and --serve-news: also start the fake TVmaze
#              (crates/fusenet-testserver/examples/serve-tvmaze.rs) on a free loopback port, with
#              the show Show (2013, TheTVDB id 81189, the id of the fake indexer's episodes): one
#              episode of season 1 that has aired and one that airs in 30 days. The config gets
#              [series] metadata_url at it. $RUN/tvmaze.requests has a line for each request.
#   --serve-tmdb
#              with --serve and --serve-news: also start the fake TMDB (serve-tmdb.rs), with
#              [movies] metadata_url at it. It takes $TMDB_KEY, which is not in the config, and
#              knows Film (2020, at home) and Film Returns (in cinemas since yesterday).
#   --serve-pushover
#              with --serve and --serve-news: also start the fake Pushover (serve-pushover.rs),
#              with [pushover] url at it. It takes $PUSHOVER_TOKEN and $PUSHOVER_USER, and
#              $PUSHOVER_MESSAGES has a line of JSON for each message.
#   --serve-crash-points
#              with --serve: run a second build of fusenet (target/crash-points, `--features
#              crash-points`) as the server, and as $FUSENET for the run. It reads FUSENET_CRASH_AT,
#              FUSENET_BOOT_ID and FUSENET_TEST_TUNING; the server starts with the last two set
#              (boot-1, quick), so a probe of held servers comes after 1 s, not 30 s.
set -euo pipefail
. "$(dirname "$0")/common.sh"

cd "$ROOT"
cargo build -p fusenet-cli
cargo build -p fusenet-testserver --example serve
case " $* " in *" --serve-indexer "*) cargo build -p fusenet-testserver --example serve-indexer ;; esac
case " $* " in *" --serve-tvmaze "*) cargo build -p fusenet-testserver --example serve-tvmaze ;; esac
case " $* " in *" --serve-tmdb "*) cargo build -p fusenet-testserver --example serve-tmdb ;; esac
case " $* " in *" --serve-pushover "*) cargo build -p fusenet-testserver --example serve-pushover ;; esac
crash=0
case " $* " in *" --serve-crash-points "*) crash=1 ;; esac
if [ "$crash" = 1 ]; then
  FUSENET=$TARGET/crash-points/debug/fusenet
  cargo build -p fusenet-cli --features crash-points --target-dir "$TARGET/crash-points"
fi

fixture=${FIXTURE:-}
if [ -n "$fixture" ]; then
  case_dir=$ROOT/fixtures/e2e/$fixture
  [ -f "$case_dir/expected.sha256" ] || { echo "no fixture $fixture in fixtures/e2e" >&2; exit 2; }
  random_files=${PAYLOAD:-}
  part_size=10000
else
  random_files=${PAYLOAD:-a.bin:300000 b.bin:150000 c.bin:12345}
  part_size=100000
fi

tls=0
case " $* " in *" --tls "*) tls=1 ;; esac

# --backup, --serve, --serve-news, --serve-crash-points and --part-size are ours; everything else
# goes to the first server. An empty array is expanded the way that works in bash 3.2 as well.
backup=0
web=0
web_news=0
web_indexer=0
web_tvmaze=0
web_tmdb=0
web_pushover=0
serve_args=()
while [ $# -gt 0 ]; do
  case $1 in
    --backup) backup=1 ;;
    --serve) web=1 ;;
    --serve-news) web_news=1 ;;
    --serve-indexer) web_indexer=1 ;;
    --serve-tvmaze) web_tvmaze=1 ;;
    --serve-tmdb) web_tmdb=1 ;;
    --serve-pushover) web_pushover=1 ;;
    --serve-crash-points) ;;
    --part-size) part_size=$2; shift ;;
    *) serve_args+=("$1") ;;
  esac
  shift
done
if [ "$web" = 0 ] && [ "$web_news$web_indexer$web_tvmaze$web_tmdb$web_pushover$crash" != 000000 ]; then
  echo "--serve-news, --serve-indexer, --serve-tvmaze, --serve-tmdb, --serve-pushover and --serve-crash-points need --serve" >&2
  exit 2
fi
if [ "$web_tvmaze" = 1 ] && [ "$web_news" = 0 ]; then
  echo "--serve-tvmaze needs --serve-news" >&2
  exit 2
fi
if [ "$web_tmdb$web_pushover" != 00 ] && [ "$web_news" = 0 ]; then
  echo "--serve-tmdb and --serve-pushover need --serve-news" >&2
  exit 2
fi
if [ "$web_indexer" = 1 ] && [ "$web_news" = 0 ]; then
  echo "--serve-indexer needs --serve-news" >&2
  exit 2
fi

RUN=$EVIDENCE/run-$(date +%Y%m%d-%H%M%S)-$$
mkdir -p "$RUN/payload" "$RUN/work" "$RUN/out" "$RUN/evidence"
WEB_WORK=$RUN/web-work
WEB_COMPLETE=$RUN/web-complete

if [ -n "$fixture" ]; then
  for file in "$case_dir"/*; do
    case ${file##*/} in expected.sha256 | password.txt | mapping.txt) ;; *) cp "$file" "$RUN/payload/" ;; esac
  done
  for side in password.txt mapping.txt; do
    if [ -f "$case_dir/$side" ]; then cp "$case_dir/$side" "$RUN/$side"; fi
  done
fi
also=${ALSO_FIXTURE:-}
if [ -n "$also" ]; then
  also_dir=$ROOT/fixtures/e2e/$also
  [ -f "$also_dir/expected.sha256" ] || { echo "no fixture $also in fixtures/e2e" >&2; exit 2; }
  for file in "$also_dir"/*.rar; do
    name=${file##*/}
    cp "$file" "$RUN/payload/subs.${name#archive.}"
  done
fi
archive_password=fusenet-test-pw
for spec in $random_files; do
  name=${spec%%:*}
  case $name in
    *.7z | *.zip)
      content=$RUN/archive-content.bin
      head -c "${spec#*:}" /dev/urandom > "$content"
      password=
      case $name in locked.*) password=$archive_password ;; esac
      case $name in
        *.7z) command -v 7z > /dev/null || { echo "$name needs 7z on PATH" >&2; exit 2; }
              (cd "$RUN" && 7z a -mx0 ${password:+-p"$password"} "$RUN/payload/$name" archive-content.bin > /dev/null) ;;
        *.zip) command -v zip > /dev/null || { echo "$name needs zip on PATH" >&2; exit 2; }
              (cd "$RUN" && zip -q -0 ${password:+-P "$password"} "$RUN/payload/$name" archive-content.bin) ;;
      esac
      rm -f "$content" ;;
    *) head -c "${spec#*:}" /dev/urandom > "$RUN/payload/$name" ;;
  esac
done
{
  if [ -n "$fixture" ]; then cat "$case_dir/expected.sha256"; fi
  if [ -n "$also" ]; then cat "$also_dir/expected.sha256"; fi
  for spec in $random_files; do (cd "$RUN/payload" && shasum -a 256 -- "${spec%%:*}"); done
} | LC_ALL=C sort -k2 > "$RUN/expected.sha256"

nohup "$SERVE" --dir "$RUN/payload" --nzb "$RUN/post.nzb" --stats-file "$RUN/stats" \
  --user "$USER_NAME" --password "$USER_PASSWORD" --part-size "$part_size" \
  ${serve_args[@]+"${serve_args[@]}"} > "$RUN/server.out" 2> "$RUN/server.err" &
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
    --user "$USER_NAME" --password "$USER_PASSWORD" --part-size "$part_size" \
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

web_port=0
indexer_port=0
indexer_key=
tvmaze_port=0
tmdb_port=0
tmdb_key=00112233445566778899aabbccddeeff
pushover_port=0
pushover_token=averifyapptoken000000000000000
pushover_user=uverifyuserkey0000000000000000
web_env=()
if [ "$crash" = 1 ]; then web_env=(FUSENET_TEST_TUNING=quick FUSENET_BOOT_ID=boot-1); fi
if [ "$web" = 1 ]; then
  web_port=$(free_port)
  if [ "$web_news" = 1 ]; then
    mkdir -p "$RUN/web"
    chmod 700 "$RUN/web"
    {
      echo "work_dir = \"$WEB_WORK\""
      echo
      echo "[downloads]"
      echo "complete_dir = \"$WEB_COMPLETE\""
      echo
      echo "[[server]]"
      echo 'host = "127.0.0.1"'
      echo "port = $port"
      echo "tls = false"
      echo "username = \"$USER_NAME\""
      echo "password = \"$USER_PASSWORD\""
      echo "connections = 4"
    } > "$RUN/web/config.toml"
    chmod 600 "$RUN/web/config.toml"
  fi
  if [ "$web_indexer" = 1 ]; then
    indexer_key=verify-indexer-key-0123456789abcdef0123
    : > "$RUN/indexer.faults"
    : > "$RUN/indexer.requests"
    nohup "$INDEXER" --nzb "$RUN/post.nzb" --api-key "$indexer_key" --releases 8 \
      --faults-file "$RUN/indexer.faults" --requests-file "$RUN/indexer.requests" \
      > "$RUN/indexer.out" 2> "$RUN/indexer.err" &
    echo $! > "$RUN/indexer.pid"
    disown
    indexer_port=$(wait_listening "$RUN/indexer.out" "$RUN/indexer.err" "$RUN/indexer.pid") || exit 1
    [ -n "$indexer_port" ] || { echo "the indexer never reported its address" >&2; exit 1; }
    {
      echo
      echo "[[indexer]]"
      echo "id = 3"
      echo 'name = "Fake"'
      echo "url = \"http://127.0.0.1:$indexer_port\""
      echo "api_key = \"$indexer_key\""
      echo "allow_private = true"
      echo "grab_limit = 3"
    } >> "$RUN/web/config.toml"
  fi
  if [ "$web_tvmaze" = 1 ]; then
    : > "$RUN/tvmaze.requests"
    nohup "$TVMAZE" --requests-file "$RUN/tvmaze.requests" > "$RUN/tvmaze.out" 2> "$RUN/tvmaze.err" &
    echo $! > "$RUN/tvmaze.pid"
    disown
    tvmaze_port=$(wait_listening "$RUN/tvmaze.out" "$RUN/tvmaze.err" "$RUN/tvmaze.pid") || exit 1
    [ -n "$tvmaze_port" ] || { echo "the TVmaze never reported its address" >&2; exit 1; }
    {
      echo
      echo "[series]"
      echo "metadata_url = \"http://127.0.0.1:$tvmaze_port\""
    } >> "$RUN/web/config.toml"
  fi
  if [ "$web_tmdb" = 1 ]; then
    # Two movies: one that came out at home long ago, and one that is in cinemas since yesterday.
    cat > "$RUN/tmdb.json" <<MOVIES
[{"id": 603, "title": "Film", "release_date": "2020-02-14", "imdb": "tt0133093", "popularity": 80,
  "releases": [{"country": "US", "kind": "theatrical", "day": "2020-02-14"},
               {"country": "US", "kind": "digital", "day": "2020-05-01"}]},
 {"id": 604, "title": "Film Returns", "release_date": "$(date -u -d yesterday +%F)", "popularity": 90,
  "releases": [{"country": "US", "kind": "theatrical", "day": "$(date -u -d yesterday +%F)"}]}]
MOVIES
    nohup "$TMDB" --catalog "$RUN/tmdb.json" --api-key "$tmdb_key" > "$RUN/tmdb.out" 2> "$RUN/tmdb.err" &
    echo $! > "$RUN/tmdb.pid"
    disown
    tmdb_port=$(wait_listening "$RUN/tmdb.out" "$RUN/tmdb.err" "$RUN/tmdb.pid") || exit 1
    [ -n "$tmdb_port" ] || { echo "the TMDB never reported its address" >&2; exit 1; }
    {
      echo
      echo "[movies]"
      echo "metadata_url = \"http://127.0.0.1:$tmdb_port\""
    } >> "$RUN/web/config.toml"
  fi
  if [ "$web_pushover" = 1 ]; then
    : > "$RUN/pushover.messages"
    nohup "$PUSHOVER" --app-token "$pushover_token" --user-key "$pushover_user" \
      --messages-file "$RUN/pushover.messages" > "$RUN/pushover.out" 2> "$RUN/pushover.err" &
    echo $! > "$RUN/pushover.pid"
    disown
    pushover_port=$(wait_listening "$RUN/pushover.out" "$RUN/pushover.err" "$RUN/pushover.pid") || exit 1
    [ -n "$pushover_port" ] || { echo "the Pushover never reported its address" >&2; exit 1; }
    {
      echo
      echo "[pushover]"
      echo "url = \"http://127.0.0.1:$pushover_port\""
    } >> "$RUN/web/config.toml"
  fi
  nohup env ${web_env[@]+"${web_env[@]}"} "$FUSENET" serve --config "$RUN/web/config.toml" --listen "127.0.0.1:$web_port" \
    > "$RUN/web.out" 2> "$RUN/web.err" &
  echo $! > "$RUN/web.pid"
  disown
  for _ in $(seq 100); do
    curl -fs "http://127.0.0.1:$web_port/ping" > /dev/null 2>&1 && break
    kill -0 "$(cat "$RUN/web.pid")" 2> /dev/null || { cat "$RUN/web.err" >&2; exit 1; }
    sleep 0.1
  done
  curl -fs "http://127.0.0.1:$web_port/ping" > /dev/null || { echo "fusenet serve never answered" >&2; exit 1; }
fi

cat > "$RUN/env.sh" <<ENV
export RUN="$RUN"
export FUSENET="$FUSENET"
export PORT=$port
export BACKUP_PORT=$backup_port
export TLS=$tls
export FIXTURE="$fixture"
export PART_SIZE=$part_size
export CONFIG="$RUN/config.toml"
export NZB="$RUN/post.nzb"
export WEB_PORT=$web_port
export WEB_DIR="$RUN/web"
export WEB_WORK="$WEB_WORK"
export WEB_COMPLETE="$WEB_COMPLETE"
export WEB_OUT="$RUN/web.out"
export WEB_ERR="$RUN/web.err"
export WEB_URL=http://127.0.0.1:$web_port
export INDEXER_PORT=$indexer_port
export INDEXER_KEY="$indexer_key"
export INDEXER_URL=http://127.0.0.1:$indexer_port
export INDEXER_FAULTS="$RUN/indexer.faults"
export INDEXER_REQUESTS="$RUN/indexer.requests"
export TVMAZE_PORT=$tvmaze_port
export TVMAZE_URL=http://127.0.0.1:$tvmaze_port
export TVMAZE_REQUESTS="$RUN/tvmaze.requests"
export TMDB_PORT=$tmdb_port
export TMDB_URL=http://127.0.0.1:$tmdb_port
export TMDB_KEY=$tmdb_key
export PUSHOVER_PORT=$pushover_port
export PUSHOVER_TOKEN=$pushover_token
export PUSHOVER_USER=$pushover_user
export PUSHOVER_MESSAGES="$RUN/pushover.messages"
ENV
# ln -f removes the link and makes it again, which two launches at once trip over; a rename does not.
ln -sn "$RUN" "$RUN/latest" && mv -fT "$RUN/latest" "$EVIDENCE/latest"
echo "RUN=$RUN"
