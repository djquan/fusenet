#!/usr/bin/env bash
# Runs packaging/compose.yaml as written, with a real Docker daemon and no mocks: builds the image
# from the file, brings the service up against a temporary downloads folder, waits for the image's
# HEALTHCHECK, reads the setup token from the log, checks what the file sets on the container, and
# takes everything down again.
#
# usage: packaging/test-compose.sh [--no-build]
#   --no-build   use the image $FUSENET_IMAGE as it is
# environment:
#   FUSENET_IMAGE      the image tag (default fusenet-compose-test)
#   IMAGE_BUILD_ARGS  more arguments for `docker compose build`
# needs: docker with the compose plugin, curl. Host port 7272 must be free.
set -uo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
file=$root/packaging/compose.yaml
export FUSENET_IMAGE=${FUSENET_IMAGE:-fusenet-compose-test}
build=1
case "${1:-}" in
  "") ;;
  --no-build) build=0 ;;
  *) echo "usage: $0 [--no-build]" >&2; exit 2 ;;
esac

work=$(mktemp -d "${TMPDIR:-/tmp}/fusenet-compose-test.XXXXXX")
export FUSENET_DOWNLOADS=$work/downloads
mkdir -p "$FUSENET_DOWNLOADS"
project=fusenet-compose-test-$$
compose() { docker compose -p "$project" -f "$file" "$@"; }
failed=0

cleanup() {
  compose down -v --remove-orphans > /dev/null 2>&1
  [ "$build" = 0 ] || docker image rm -f "$FUSENET_IMAGE" > /dev/null 2>&1
  rm -rf "$work"
}
trap cleanup EXIT

ok() { echo "PASS  $1"; }
bad() { echo "FAIL  $1"; failed=1; }
expect() {
  local what=$1
  shift
  if "$@" > /dev/null 2>&1; then ok "$what"; else bad "$what"; fi
}
die() { echo "FAIL  $1" >&2; exit 1; }

docker info > /dev/null 2>&1 || die "docker does not answer; is the daemon running and is this user allowed to use it?"
docker compose version > /dev/null 2>&1 || die "the docker compose plugin is needed"
command -v curl > /dev/null || die "curl is needed"
compose config -q || die "compose.yaml does not parse"

if [ "$build" = 1 ]; then
  # shellcheck disable=SC2086
  compose build ${IMAGE_BUILD_ARGS:-} > "$work/build.log" 2>&1 || { tail -30 "$work/build.log"; die "compose build failed"; }
fi
compose up -d --wait --wait-timeout 90 > "$work/up.log" 2>&1 || { cat "$work/up.log"; compose logs; die "compose up did not reach healthy"; }
ok "compose up --wait: the service is healthy by the image's HEALTHCHECK"

cid=$(compose ps -q fusenet)
logs=$(compose logs --no-log-prefix fusenet 2>&1)
expect "the log has a 32-character setup token" \
  grep -q '^fusenet: setup token: [0-9a-f]\{32\}$' <<< "$logs"
expect "the log has the first-run line for http://localhost:7272/setup" \
  grep -q '^fusenet: first run. Open http://localhost:7272/setup' <<< "$logs"
expect "no warning about the open-file limit: the file's ulimit reached the container" \
  test -z "$(grep 'limit on open files is low' <<< "$logs")"
expect "/ping answers on the published port 7272" \
  test "$(curl -s -m 10 http://127.0.0.1:7272/ping)" = '{"status":"OK"}'
expect "a first run sends the UI to /setup" \
  test "$(curl -s -m 10 -o /dev/null -w '%{http_code}' http://127.0.0.1:7272/)" = 303
expect "nofile is 65536:65536" \
  test "$(docker inspect --format '{{range .HostConfig.Ulimits}}{{.Name}}={{.Soft}}:{{.Hard}}{{end}}' "$cid")" = nofile=65536:65536
expect "the restart policy is on-failure" \
  test "$(docker inspect --format '{{.HostConfig.RestartPolicy.Name}}' "$cid")" = on-failure
expect "the stop timeout is 30 s" \
  test "$(docker inspect --format '{{.Config.StopTimeout}}' "$cid")" = 30
expect "/downloads is the bind mount of the downloads folder" \
  test "$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/downloads"}}{{.Source}}{{end}}{{end}}' "$cid")" = "$FUSENET_DOWNLOADS"
expect "/config is a named volume" \
  test "$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/config"}}{{.Type}}{{end}}{{end}}' "$cid")" = volume

compose down -v > "$work/down.log" 2>&1
expect "compose down -v removes the container" test -z "$(docker ps -aq --filter "label=com.docker.compose.project=$project")"
expect "compose down -v removes the volume" test -z "$(docker volume ls -q --filter "label=com.docker.compose.project=$project")"

echo
if [ "$failed" = 0 ]; then echo "RESULT: pass"; else echo "RESULT: FAIL"; fi
exit "$failed"
