#!/usr/bin/env bash
# Builds the Docker image and runs it four ways, with real sockets and no mocks:
#
#   A  first run     a named volume, no config file, the default bridge network. The image makes
#                    /config/config.toml (mode 0600, owned by the non-root user), prints the setup
#                    token, passes its own HEALTHCHECK, keeps its config over a restart and stops
#                    on SIGTERM with exit 0. The image holds the CA bundle.
#   B  the outside   the host network, the user of whoever runs this script, a config that names
#                    a TLS news server (fusenet-testserver --tls) and an HTTPS indexer
#                    (serve-indexer --tls). The container searches the indexer over HTTPS, grabs a
#                    release (an HTTPS download of its NZB), downloads it over TLS NNTP, and the
#                    file it finishes has the server's SHA-256. The test CA reaches the container
#                    through SSL_CERT_FILE, as a private CA would.
#   C  public HTTPS  the same image with no SSL_CERT_FILE asks https://example.com as an
#                    indexer. The answer is not Newznab, and what the server says about it is not a
#                    certificate error: the image's own CA bundle verified a real certificate.
#   D  built-in TLS  [web] tls_cert_file and tls_key_file from fixtures/web/tls. The container's
#                    HEALTHCHECK (fusenet health, through the server's own certificate) turns
#                    healthy, and curl trusts the fixture CA and gets /ping over HTTPS.
#
# usage: packaging/test-image.sh [--no-build] [--offline]
#   --no-build   test $IMAGE as it is
#   --offline    skip C, which needs the Internet
# environment:
#   IMAGE              the image tag to build and test (default fusenet-image-test)
#   CARGO_BUILD_JOBS   passed to the build as --build-arg
#   IMAGE_BUILD_ARGS   more arguments for `docker build`, for example "--cpuset-cpus 0-3"
# needs: docker, cargo (to build the test servers), curl, jq, tar, sha256sum.
set -uo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
image=${IMAGE:-fusenet-image-test}
build=1
public=1
for arg in "$@"; do
  case "$arg" in
    --no-build) build=0 ;;
    --offline) public=0 ;;
    *) echo "usage: $0 [--no-build] [--offline]" >&2; exit 2 ;;
  esac
done

work=$(mktemp -d "${TMPDIR:-/tmp}/fusenet-image-test.XXXXXX")
tag=$$
failed=0
containers=()
volumes=()
pids=()

cleanup() {
  local pid c v
  for pid in ${pids[@]+"${pids[@]}"}; do kill "$pid" 2> /dev/null; done
  for c in ${containers[@]+"${containers[@]}"}; do docker rm -f "$c" > /dev/null 2>&1; done
  for v in ${volumes[@]+"${volumes[@]}"}; do docker volume rm -f "$v" > /dev/null 2>&1; done
  rm -rf "$work"
}
trap cleanup EXIT

ok() { echo "PASS  $1"; }
bad() { echo "FAIL  $1"; failed=1; }
expect() { # description, command...
  local what=$1
  shift
  if "$@" > /dev/null 2>&1; then ok "$what"; else bad "$what"; fi
}
die() { echo "FAIL  $1" >&2; exit 1; }

docker info > /dev/null 2>&1 || die "docker does not answer; is the docker daemon running and is this user allowed to use it?"
for tool in curl jq tar sha256sum cargo; do
  command -v "$tool" > /dev/null || die "$tool is needed"
done

# --- the compiler of the image is the one the repository pins
pinned=$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$root/rust-toolchain.toml")
built_with=$(sed -n 's/^ARG RUST_VERSION=\(.*\)/\1/p' "$root/Dockerfile")
expect "the Dockerfile compiles with the toolchain rust-toolchain.toml pins ($pinned)" test "$pinned" = "$built_with"

# --- build
if [ "$build" = 1 ]; then
  args=(--build-arg "RUST_VERSION=$built_with")
  [ -z "${CARGO_BUILD_JOBS:-}" ] || args+=(--build-arg "CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS")
  started=$SECONDS
  # shellcheck disable=SC2086
  docker build ${IMAGE_BUILD_ARGS:-} "${args[@]}" -t "$image" "$root" > "$work/build.log" 2>&1 \
    || { tail -30 "$work/build.log"; die "docker build failed"; }
  echo "built $image in $((SECONDS - started)) s"
fi
size=$(docker image inspect --format '{{.Size}}' "$image") || die "no image $image"
echo "image size: $(docker image ls --format '{{.Size}}' "$image") as docker lists it ($size bytes by docker image inspect)"
expect "the image is under 100 MB" test "$size" -lt 100000000

# Decrypt a real fixture on a read-only filesystem with the decoder limits the engine uses.
check_decoder() {
  docker run --rm -i --network none --read-only \
    -v "$root/fixtures/e2e/archives/post.7z:/post.7z:ro" \
    --entrypoint /usr/bin/prlimit "$image" \
    --as=1073741824 --core=0 --fsize=0 --cpu=30 -- /usr/bin/7z x -so -t7z -mmt1 -bse0 -bsp0 -- /post.7z \
    < "$root/fixtures/e2e/archives/password.txt" > "$work/extracted" &&
    echo "3684189c5143f2f8dcff58744f504e3e0e510d99e146614df5b5c77d2cfc7711  $work/extracted" | sha256sum -c -
}
expect "the non-root image decodes an encrypted archive through a bounded pipe" check_decoder

check_probe() {
  local protocols
  protocols=$(docker run --rm --network none --read-only --entrypoint /usr/bin/ffprobe "$image" -v error -protocols) || return 1
  [ "$(printf '%s\n' "$protocols" | awk '/^  / {print $1}' | sort -u)" = pipe ] || return 1
  docker run --rm -i --network none --read-only --entrypoint /usr/bin/prlimit "$image" \
    --as=536870912 --core=0 --fsize=0 --cpu=5 -- /usr/bin/ffprobe -v error -protocol_whitelist pipe -f matroska \
    -show_entries stream=codec_name,color_transfer:stream_tags=language -of json -i pipe:0 \
    < "$root/fixtures/web/media-info/sample.mkv" | jq -e '.streams[0].color_transfer == "smpte2084" and .streams[1].tags.language == "fra" and .streams[2].tags.language == "eng"'
}
expect "the pipe-only media reader recognizes the local HDR fixture and its languages" check_probe

# --- the test servers
target=${CARGO_TARGET_DIR:-$root/target}
(cd "$root" && cargo build -q -p fusenet-testserver --example serve --example serve-indexer) \
  || die "cannot build the test servers"
mkdir -p "$work/payload" "$work/downloads"

wait_listening() { # output file -> the port it says
  local file=$1 port
  for _ in $(seq 100); do
    port=$(sed -n 's/^listening 127.0.0.1:\([0-9]*\)$/\1/p' "$file" | head -1)
    [ -z "$port" ] || { echo "$port"; return 0; }
    sleep 0.1
  done
  return 1
}

"$target/debug/examples/serve" --tls --user newsuser --password newspass \
  --synthetic demo.bin:3000000 --nzb "$work/demo.nzb" --expected "$work/expected.sha256" \
  --stats-file "$work/news.stats" > "$work/news.out" 2> "$work/news.err" &
pids+=($!)
nntp_port=$(wait_listening "$work/news.out") || die "the TLS news server never started"
: > "$work/indexer.requests"
"$target/debug/examples/serve-indexer" --tls --nzb "$work/demo.nzb" --api-key indexerkey --releases 3 \
  --requests-file "$work/indexer.requests" > "$work/indexer.out" 2> "$work/indexer.err" &
pids+=($!)
indexer_port=$(wait_listening "$work/indexer.out") || die "the HTTPS indexer never started"
echo "TLS news server on 127.0.0.1:$nntp_port, HTTPS indexer on 127.0.0.1:$indexer_port"

# --- helpers
health_of() { docker inspect --format '{{if .State.Health}}{{.State.Health.Status}}{{end}}' "$1" 2> /dev/null; }
wait_healthy() { # container, seconds
  local end=$((SECONDS + $2))
  while [ "$SECONDS" -lt "$end" ]; do
    [ "$(health_of "$1")" = healthy ] && return 0
    [ "$(docker inspect --format '{{.State.Running}}' "$1" 2> /dev/null)" = true ] || return 1
    sleep 0.5
  done
  return 1
}
new_container() { containers+=("$1"); }
free_port() {
  local port
  for port in $(seq 21000 21400 | sort -R); do
    (exec 3<> "/dev/tcp/127.0.0.1/$port") 2> /dev/null || { echo "$port"; return 0; }
  done
  return 1
}
key_in() { sed -n "s/^$2 = \"\\(.*\\)\"/\\1/p" "$1" | head -1; }
health_flags=(--health-interval=2s --health-timeout=5s --health-start-period=1s --health-retries=3)

# =========================================================================================
echo
echo "== A: first run on a named volume"
vol=fusenet-image-test-config-$tag
volumes+=("$vol")
docker volume create "$vol" > /dev/null
a=fusenet-image-test-a-$tag
new_container "$a"
docker run -d --name "$a" -p 127.0.0.1::7272 --ulimit nofile=65536:65536 "${health_flags[@]}" \
  -v "$vol:/config" "$image" > /dev/null || die "cannot start the first-run container"
expect "the container turns healthy by the image's own HEALTHCHECK (fusenet health)" wait_healthy "$a" 60
expect "it runs as 65532:65532, not root" \
  test "$(docker inspect --format '{{.Config.User}}' "$a")" = 65532:65532
logs=$(docker logs "$a" 2>&1)
expect "the log says it made /config/config.toml" \
  grep -q 'no config file was found: this one was made config=/config/config.toml' <<< "$logs"
expect "the log has a 32-character setup token and a first-run line for http://localhost:7272" \
  sh -c "echo \"\$1\" | grep -q '^fusenet: setup token: [0-9a-f]\{32\}\$' && echo \"\$1\" | grep -q '^fusenet: first run. Open http://localhost:7272/setup'" _ "$logs"
expect "no warning about the open-file limit with --ulimit nofile=65536" \
  test -z "$(grep 'limit on open files is low' <<< "$logs")"
a_port=$(docker port "$a" 7272/tcp | head -1 | sed 's/.*://')
expect "/ping answers on the published port" \
  test "$(curl -s -m 10 "http://127.0.0.1:$a_port/ping")" = '{"status":"OK"}'
expect "a first run sends the UI to /setup" \
  test "$(curl -s -m 10 -o /dev/null -w '%{http_code} %{redirect_url}' "http://127.0.0.1:$a_port/")" = "303 http://127.0.0.1:$a_port/setup"
docker cp "$a:/config" - > "$work/config.tar" 2> /dev/null
expect "/config belongs to 65532, config.toml is mode 0600 and logs/ 0700" \
  sh -c "tar -tvf '$work/config.tar' | grep -q '^d[rwx-]* 65532/65532 .* config/\$' && tar -tvf '$work/config.tar' | grep -q '^-rw------- 65532/65532 .* config/config.toml\$' && tar -tvf '$work/config.tar' | grep -q '^drwx------ 65532/65532 .* config/logs/\$'"
expect "config.toml holds the three generated keys" \
  sh -c "[ \"\$(tar -xOf '$work/config.tar' config/config.toml | grep -c '^\(api_key\|nzb_key\|feed_key\) = ')\" = 3 ]"
expect "docker exec runs the health command by hand: exit 0" \
  docker exec "$a" /usr/local/bin/fusenet health
docker cp "$a:/etc/ssl/certs/ca-certificates.crt" "$work/image-ca.crt" 2> /dev/null
expect "the image holds a CA bundle of public roots" \
  test "$(grep -c 'BEGIN CERTIFICATE' "$work/image-ca.crt" 2> /dev/null)" -gt 100
docker cp "$a:/usr/share/zoneinfo/zone.tab" "$work/zone.tab" 2> /dev/null
docker cp "$a:/usr/share/zoneinfo/America/Los_Angeles" "$work/zone" 2> /dev/null
expect "local schedules list named zones" grep -q America/Los_Angeles "$work/zone.tab"
expect "the image has TZif rules for clock changes" test "$(head -c 4 "$work/zone")" = TZif
docker cp "$a:/usr/share/doc/fusenet/." "$work/image-doc" 2> /dev/null
expect "the image holds LICENSE and THIRD-PARTY-NOTICES as the repository has them" \
  sh -c "cmp '$work/image-doc/LICENSE' '$root/LICENSE' && cmp '$work/image-doc/THIRD-PARTY-NOTICES' '$root/THIRD-PARTY-NOTICES'"
for package in 7zip util-linux libsmartcols1 libstdc++6; do
  expect "the image keeps the $package copyright notice with fusenet" \
    test -s "$work/image-doc/archive/$package/copyright"
done
expect "docker stop (SIGTERM) ends the server with exit 0 and it logs 'stopped'" \
  sh -c "docker stop -t 10 '$a' > /dev/null && [ \"\$(docker inspect --format '{{.State.ExitCode}}' '$a')\" = 0 ] && docker logs '$a' 2>&1 | grep -q 'fusenet_server::serve: stopped'"
docker start "$a" > /dev/null
expect "the volume keeps the config over a restart: the container is healthy again" wait_healthy "$a" 60
expect "and the config was made only once" \
  test "$(docker logs "$a" 2>&1 | grep -c 'no config file was found')" = 1
docker rm -f "$a" > /dev/null 2>&1

# =========================================================================================
echo
echo "== B: a TLS news server and an HTTPS indexer, from the host network"
conf=$work/conf
mkdir -p "$conf" "$work/downloads"
cp "$root/fixtures/nntp/tls/ca.pem" "$conf/test-ca.pem"
cat "$work/image-ca.crt" "$root/fixtures/nntp/tls/ca.pem" > "$conf/ca-bundle.pem"
b_web=$(free_port) || die "no free port"
cat > "$conf/config.toml" <<CONF
work_dir = "/downloads/incomplete"

[web]
listen = "127.0.0.1:$b_web"

[downloads]
complete_dir = "/downloads/complete"

[[server]]
host = "127.0.0.1"
port = $nntp_port
tls = true
ca_file = "/config/test-ca.pem"
username = "newsuser"
password = "newspass"
connections = 4

[[indexer]]
id = 3
name = "Fake"
url = "https://127.0.0.1:$indexer_port"
api_key = "indexerkey"
allow_private = true
CONF
chmod 600 "$conf/config.toml"
b=fusenet-image-test-b-$tag
new_container "$b"
docker run -d --name "$b" --network host --user "$(id -u):$(id -g)" --ulimit nofile=65536:65536 \
  "${health_flags[@]}" -e SSL_CERT_FILE=/config/ca-bundle.pem \
  -v "$conf:/config" -v "$work/downloads:/downloads" "$image" > /dev/null || die "cannot start container B"
expect "the container is healthy" wait_healthy "$b" 60
full=$(key_in "$conf/config.toml" api_key)
base=http://127.0.0.1:$b_web
expect "the server has the three keys and the default categories in the file it was given" \
  test -n "$full" -a "$(grep -c '^name = "\(tv\|movies\|music\)"' "$conf/config.toml")" = 3

search=$(curl -s -m 30 -H "X-Api-Key: $full" "$base/api/v1/search?query=&type=tvsearch&categories=5000")
expect "a search through the HTTPS indexer lists its 3 releases" \
  test "$(jq 'length' <<< "$search" 2> /dev/null)" = 3
# The fake indexer writes its request file every 100 ms.
indexer_saw() { grep -q "$1" "$work/indexer.requests"; }
eventually() { # command...: true within 5 s
  local end=$((SECONDS + 5))
  until "$@" || [ "$SECONDS" -ge "$end" ]; do sleep 0.2; done
  "$@"
}
expect "the fake indexer saw the caps over TLS" eventually indexer_saw '^caps '
expect "the fake indexer saw the search over TLS" eventually indexer_saw '^search tvsearch '
grab=$(curl -s -m 30 -o /dev/null -w '%{http_code}' -X POST -H "X-Api-Key: $full" -H 'Content-Type: application/json' \
  -d '{"guid":"tvdb81189s1e2","indexerId":3}' "$base/api/v1/search")
expect "grabbing a release is accepted (200)" test "$grab" = 200
finished() {
  curl -s -m 10 "$base/api?mode=history&output=json&apikey=$full" \
    | jq -e '[.history.slots[] | select(.status == "Completed")] | length >= 1' > /dev/null 2>&1
}
end=$((SECONDS + 90))
until finished || [ "$SECONDS" -ge "$end" ]; do sleep 1; done
expect "the job completes: the NZB came over HTTPS and the articles over TLS NNTP" finished
expect "the indexer served the NZB download" eventually indexer_saw '^download tvdb81189s1e2 '
got=$(find "$work/downloads/complete" -name demo.bin -exec sha256sum {} + 2> /dev/null | head -1 | cut -d' ' -f1)
want=$(cut -d' ' -f1 "$work/expected.sha256")
expect "the finished demo.bin has the SHA-256 the news server was made from" test -n "$got" -a "$got" = "$want"
expect "the TLS news server logged in and served bodies for it" \
  sh -c "grep -q '^auth_successes=[1-9]' '$work/news.stats' && grep -q '^bodies=[1-9]' '$work/news.stats'"
expect "the data is the invoking user's, not root's, so a bind mount stays usable" \
  test "$(stat -c %u "$work/downloads/complete")" = "$(id -u)"
docker rm -f "$b" > /dev/null 2>&1

# =========================================================================================
echo
if [ "$public" = 1 ]; then
  echo "== C: the image's own CA bundle against a public HTTPS host"
  c_conf=$work/conf-c
  mkdir -p "$c_conf"
  c_web=$(free_port) || die "no free port"
  cat > "$c_conf/config.toml" <<CONF
[web]
listen = "127.0.0.1:$c_web"

[[indexer]]
id = 7
name = "Example"
url = "https://example.com"
api_key = "none"

[[indexer]]
id = 8
name = "Fake, whose CA the image does not trust"
url = "https://127.0.0.1:$indexer_port"
api_key = "indexerkey"
allow_private = true
CONF
  chmod 600 "$c_conf/config.toml"
  c=fusenet-image-test-c-$tag
  new_container "$c"
  docker run -d --name "$c" --network host --user "$(id -u):$(id -g)" "${health_flags[@]}" \
    -v "$c_conf:/config" "$image" > /dev/null || die "cannot start container C"
  expect "the container is healthy" wait_healthy "$c" 60
  c_key=$(key_in "$c_conf/config.toml" api_key)
  tested=$(curl -s -m 60 -X POST -H "X-Api-Key: $c_key" "http://127.0.0.1:$c_web/api/v1/indexer/testall")
  echo "indexer testall: $tested"
  said() { jq -r --argjson id "$1" '.[] | select(.id == $id) | .validationFailures[0].errorMessage' <<< "$tested"; }
  # A transport failure, a certificate refusal among them, is "The indexer is not answering"
  # (crates/fusenet-server/src/indexers/classify.rs). Any HTTP answer is something else: here
  # example.com's 404.
  expect "the fake indexer, signed by a CA the image does not know, is refused: not answering" \
    test "$(said 8)" = "The indexer is not answering"
  expect "example.com is answered over HTTPS, verified by the image's CA bundle: it said 404, not 'not answering'" \
    test "$(said 7)" = "No such item"
  docker rm -f "$c" > /dev/null 2>&1
else
  echo "== C: skipped (--offline)"
fi

# =========================================================================================
echo
echo "== D: the server's own HTTPS inside the image"
d_conf=$work/conf-d
mkdir -p "$d_conf"
cp "$root/fixtures/web/tls/fullchain.pem" "$d_conf/fullchain.pem"
cp "$root/fixtures/web/tls/server-sec1.key" "$d_conf/key.pem"
chmod 600 "$d_conf/key.pem"
printf '[web]\nlisten = "0.0.0.0:7272"\ntls_cert_file = "fullchain.pem"\ntls_key_file = "key.pem"\n' > "$d_conf/config.toml"
chmod 600 "$d_conf/config.toml"
d=fusenet-image-test-d-$tag
new_container "$d"
docker run -d --name "$d" --user "$(id -u):$(id -g)" -p 127.0.0.1::7272 "${health_flags[@]}" \
  -v "$d_conf:/config" "$image" > /dev/null || die "cannot start container D"
expect "the container is healthy: fusenet health reached its own HTTPS through its certificate" wait_healthy "$d" 60
d_port=$(docker port "$d" 7272/tcp | head -1 | sed 's/.*://')
expect "curl trusting only the fixture CA gets /ping over HTTPS" \
  test "$(curl -s -m 10 --resolve "localhost:$d_port:127.0.0.1" --cacert "$root/fixtures/web/tls/ca.pem" "https://localhost:$d_port/ping")" = '{"status":"OK"}'
expect "a cleartext request to the HTTPS port is not answered in HTTP" \
  test -z "$(curl -si -m 5 "http://127.0.0.1:$d_port/ping" 2> /dev/null | sed -n '1{/^HTTP\//p}')"
expect "the log says it serves HTTPS" sh -c "docker logs '$d' 2>&1 | grep -q 'serving HTTPS certificate=/config/fullchain.pem'"
docker rm -f "$d" > /dev/null 2>&1

echo
if [ "$failed" = 0 ]; then echo "RESULT: pass"; else echo "RESULT: FAIL"; fi
exit "$failed"
