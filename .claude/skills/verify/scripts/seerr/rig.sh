# Sourced by serve-seerr.sh, after common.sh. Runs the real Seerr in a container that has no network at
# all, past its setup, with a Unix socket for each thing it may reach.
#
#   the host                                      the container of Seerr (only a loopback)
#   fusenet serve  <- gate <- sock/fusenet.sock   <- relay <- fusenet:6789
#   serve-tmdb     <- gate <- sock/tmdb.sock      <- relay <- https://api.themoviedb.org
#   curl           ->         sock/seerr.sock     -> relay -> 127.0.0.1:5055
#                                                 neighbours.mjs: sonarr:8989, plex:32400
#
# Seerr has the address of TMDB and a key for it built in. Its hosts file says TMDB is its own loopback,
# and it trusts a certificate authority made for the run (NODE_EXTRA_CA_CERTS).

IMAGE_SEERR=ghcr.io/seerr-team/seerr@sha256:aadee014b40e28cf9aa4928bc9d1183a6eb08f8c44d543cddc9efdcb16549be2
SEERR_DIR=$RUN/seerr
SEERR_SOCK= # made by seerr_start below /tmp, since the path of a socket has at most 107 bytes
SEERR=fusenet-verify-seerr-$$
SEERR_GATE=fusenet-verify-seerr-gate-$$
SEERR_KEY=$(printf 'seerr-%s' "$RUN" | shasum | cut -c1-32)

# find_docker: sets docker_cmd, or fails when no Docker answers.
find_docker() {
  if [ -n "${DOCKER:-}" ]; then docker_cmd=($DOCKER)
  elif docker info > /dev/null 2>&1; then docker_cmd=(docker)
  elif sudo -n docker info > /dev/null 2>&1; then docker_cmd=(sudo -n docker)
  else return 1; fi
}
dk() { "${docker_cmd[@]}" "$@"; }

# A node program of Seerr's image, as this user, with no network.
in_image() { dk run --rm --network none --user "$(id -u):$(id -g)" "$@"; }

# seerr_tmdb_key: the key to TMDB that is built into Seerr, which the fake TMDB must take.
seerr_tmdb_key() {
  in_image "$IMAGE_SEERR" sed -n "s/.*api_key: '\([0-9a-f]*\)'.*/\1/p" /app/dist/api/themoviedb/index.js
}

seerr_certificates() {
  local tls=$SEERR_DIR/tls key=(-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes)
  openssl req -x509 "${key[@]}" -keyout "$tls/ca.key" -out "$tls/ca.pem" -days 2 -subj '/CN=fusenet journey' &&
    openssl req "${key[@]}" -keyout "$tls/tmdb.key" -out "$tls/tmdb.csr" -subj /CN=api.themoviedb.org &&
    echo subjectAltName=DNS:api.themoviedb.org > "$tls/names" &&
    openssl x509 -req -in "$tls/tmdb.csr" -CA "$tls/ca.pem" -CAkey "$tls/ca.key" -CAcreateserial -days 2 \
      -extfile "$tls/names" -out "$tls/tmdb.pem"
}

# seerr_start TMDB_PORT FUSENET_PORT: Seerr, past its setup, with its administrator, answering.
# $SEERR_DIR/neighbours.json has the shows of the Sonarr and the Plex beside it.
seerr_start() {
  mkdir -p "$SEERR_DIR"/{config,tls}
  SEERR_SOCK=$(mktemp -d /tmp/fusenet-seerr.XXXXXX) || return 1
  seerr_certificates || return 1
  jq -n --arg key "$SEERR_KEY" '{
    main: {apiKey: $key, mediaServerType: 1, versionCheck: false},
    public: {initialized: true},
    plex: {name: "Plex", ip: "plex", port: 32400, useSsl: false, libraries: [{id: "1", name: "Shows", enabled: true, type: "show"}]},
    jobs: (["plex-recently-added-scan", "plex-full-scan", "plex-watchlist-sync", "plex-refresh-token", "radarr-scan", "sonarr-scan",
      "availability-sync", "download-sync", "download-sync-reset", "image-cache-cleanup", "process-blocklisted-tags"]
      | map({key: ., value: {schedule: "0 0 0 1 1 *"}}) | from_entries)
  }' > "$SEERR_DIR/config/settings.json"
  # Seerr's own migrations and its own test users make the database: an administrator with number 1.
  in_image -v "$SEERR_DIR/config:/app/config" "$IMAGE_SEERR" node -e '
    require("/app/dist/utils/seedTestDb").seedTestDb({ withMigrations: true, allowOutsideTest: true })
      .then(() => process.exit(0), (error) => { console.error(error); process.exit(1); })' || return 1
  dk run -d --name "$SEERR_GATE" --network host --user "$(id -u):$(id -g)" -v "$here/seerr:/rig:ro" -v "$SEERR_SOCK:/sock" \
    "$IMAGE_SEERR" node /rig/relay.mjs "/sock/tmdb.sock=127.0.0.1:$1" "/sock/fusenet.sock=127.0.0.1:$2" || return 1
  dk run -d --name "$SEERR" --network none --user "$(id -u):$(id -g)" -e NODE_EXTRA_CA_CERTS=/tls/ca.pem -e TZ=UTC \
    --add-host api.themoviedb.org:127.0.0.1 --add-host fusenet:127.0.0.1 --add-host sonarr:127.0.0.1 --add-host plex:127.0.0.1 \
    -v "$here/seerr:/rig:ro" -v "$SEERR_DIR/tls:/tls:ro" -v "$SEERR_DIR/neighbours.json:/neighbours.json:ro" \
    -v "$SEERR_DIR/config:/app/config" -v "$SEERR_SOCK:/sock" "$IMAGE_SEERR" || return 1
  dk exec -d -e RELAY_CERT=/tls/tmdb.pem -e RELAY_KEY=/tls/tmdb.key "$SEERR" sh -c 'exec node /rig/relay.mjs \
    tls:127.0.0.1:443=/sock/tmdb.sock 127.0.0.1:6789=/sock/fusenet.sock /sock/seerr.sock=127.0.0.1:5055 > /tmp/relay.log 2>&1' || return 1
  dk exec -d "$SEERR" sh -c 'exec node /rig/neighbours.mjs /neighbours.json 8989 32400 > /tmp/neighbours.log 2>&1' || return 1
  wait_until 90 seerr_answers
}
seerr_answers() { [ "$(seerr GET /auth/me | jq -r .id 2> /dev/null)" = 1 ]; }

# seerr_stop EVIDENCE_DIR: keeps what Seerr and its neighbours logged, and removes the rest.
seerr_stop() {
  dk logs "$SEERR" > "$1/seerr.log" 2>&1
  dk exec "$SEERR" cat /tmp/relay.log /tmp/neighbours.log > "$1/neighbours.log" 2>&1
  dk rm -f -v "$SEERR" "$SEERR_GATE" > /dev/null 2>&1
  rm -rf "$SEERR_DIR" ${SEERR_SOCK:+"$SEERR_SOCK"}
}

# seerr METHOD PATH [JSON]: Seerr's API as its pages use it, with its key.
seerr() {
  local body=()
  [ $# -lt 3 ] || body=(-H 'Content-Type: application/json' --data "$3")
  curl -s -m 60 --unix-socket "$SEERR_SOCK/seerr.sock" -X "$1" -H "X-Api-Key: $SEERR_KEY" ${body[@]+"${body[@]}"} \
    ${SEERR_CURL[@]+"${SEERR_CURL[@]}"} "http://seerr/api/v1$2"
}
# seerr_code METHOD PATH [JSON]: the status alone.
seerr_code() { local SEERR_CURL=(-o /dev/null -w '%{http_code}'); seerr "$@"; }

# seerr_job JOB...: runs each of Seerr's jobs, as the Run Now of its page does, and waits for its end.
seerr_job() {
  local job
  for job in "$@"; do
    [ "$(seerr_code POST "/settings/jobs/$job/run")" = 200 ] || return 1
    wait_until 90 seerr_job_ended "$job" || return 1
  done
}
seerr_job_ended() { [ "$(seerr GET /settings/jobs | jq --arg id "$1" '.[] | select(.id == $id) | .running')" = false ]; }
