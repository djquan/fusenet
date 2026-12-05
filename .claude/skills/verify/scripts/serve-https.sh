#!/usr/bin/env bash
# Journey: `fusenet serve` answers HTTPS itself when [web] names a certificate and a key, and
# refuses to start on a pair it cannot use (feature: serve-https). The journey stops the server
# that the launch started, gives its config the certificate chain and the SEC1 key of
# fixtures/web/tls, starts it again, and drives it with curl and openssl that trust only that
# fixture's CA: the chain it sends, the protocol a client that offers h2 first gets, a cleartext
# request, the API and the first-run line over HTTPS, `fusenet health` and `fusenet auth
# set-password` reaching it through its certificate, and the session cookie. Then it swaps in a key that belongs to
# another certificate and asserts the start is refused with exit 2 before anything listens, and
# puts the good pair back, so cleanup stops the server it left running. Needs:
#   scripts/launch.sh --serve
# Writes evidence/serve-https-*/ in the run directory.
#
# usage: scripts/serve-https.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-https

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-https.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve" >&2; exit 2; }

fixtures=$ROOT/fixtures/web/tls
config=$WEB_DIR/config.toml
tls_dir=$WEB_DIR/tls
base=https://localhost:$WEB_PORT
resolve=(--resolve "localhost:$WEB_PORT:127.0.0.1" --cacert "$fixtures/ca.pem")
status_of() { sed -n '1s/^HTTP\/[0-9.]* \([0-9]*\).*/\1/p' "$RUN/evidence/$1/stdout.txt"; }
body_of() { sed '1,/^\r\{0,1\}$/d' "$RUN/evidence/$1/stdout.txt"; }
header_of() { sed -n "s/^$2: *//Ip" "$RUN/evidence/$1/stdout.txt" | tr -d '\r' | head -1; }
get() { # label, curl args...
  local label=$1
  shift
  "$here/capture.sh" "serve-https-$label" -- curl -si -m 20 "${resolve[@]}" "$@" > /dev/null
}
key_of() { sed -n "s/^$1 = \"\\(.*\\)\"/\\1/p" "$config" | head -1; }
wait_https_ready() {
  for _ in $(seq 200); do
    curl -fs -m 2 "${resolve[@]}" "$base/ping" > /dev/null 2>&1 && return 0
    [ -f "$RUN/web.exit.$(cat "$RUN/web.pid")" ] && return 1
    sleep 0.1
  done
  return 1
}
use_pair() { # certificate file, key file: both under fixtures/web/tls
  cp "$fixtures/$1" "$tls_dir/cert.pem"
  cp "$fixtures/$2" "$tls_dir/key.pem"
  chmod 600 "$tls_dir/key.pem"
}

# --- the plain server the launch started becomes an HTTPS one
mkdir -p "$tls_dir"
use_pair fullchain.pem server-sec1.key
plain_pid=$(cat "$RUN/web.pid")
stop_web
expect "the plain server stopped on SIGTERM" test ! -d "/proc/$plain_pid"
sed -i '/^listen = /a tls_cert_file = "tls/cert.pem"\ntls_key_file = "tls/key.pem"' "$config"
expect "the config names the two files, relative to itself" \
  test "$(grep -c '^tls_\(cert\|key\)_file = "tls/' "$config")" = 2
start_web
expect "the server answers /ping over HTTPS, trusting only the fixture CA" wait_https_ready
full=$(key_of api_key)

get ping "$base/ping"
expect "/ping over HTTPS: 200" test "$(status_of serve-https-ping)" = 200
expect "the server says it serves HTTPS and reads the certificate from the file" \
  grep -q 'serving HTTPS certificate=.*/tls/cert.pem' "$WEB_ERR"

# --- what the handshake gives
get h2 --http2 -v "$base/ping"
expect "a client that offers h2 first is answered in HTTP/1.1" \
  test "$(sed -n '1s/^\(HTTP\/[0-9.]*\) .*/\1/p' "$RUN/evidence/serve-https-h2/stdout.txt")" = HTTP/1.1
expect "the server picked http/1.1 in ALPN" grep -q 'ALPN: server accepted http/1.1' "$RUN/evidence/serve-https-h2/stderr.txt"
openssl s_client -connect "127.0.0.1:$WEB_PORT" -servername localhost -CAfile "$fixtures/ca.pem" -showcerts \
  < /dev/null > "$RUN/evidence/serve-https-chain.txt" 2>&1
expect "the server sends the two certificates of the file's chain" \
  test "$(grep -c 'BEGIN CERTIFICATE' "$RUN/evidence/serve-https-chain.txt")" = 2
expect "the chain verifies against the fixture CA for localhost" \
  grep -q 'Verify return code: 0 (ok)' "$RUN/evidence/serve-https-chain.txt"
"$here/capture.sh" serve-https-other-ca -- curl -s -m 20 --resolve "localhost:$WEB_PORT:127.0.0.1" \
  --cacert "$ROOT/fixtures/nntp/tls/ca.pem" "$base/ping" > /dev/null
expect "a client that trusts another CA refuses the server (curl exit 60)" \
  test "$(cat "$RUN/evidence/serve-https-other-ca/exit-code.txt")" = 60
"$here/capture.sh" serve-https-cleartext -- curl -si -m 10 "http://127.0.0.1:$WEB_PORT/ping" > /dev/null
expect "a cleartext request to the port gets no HTTP answer" \
  test -z "$(sed -n '1{/^HTTP\//p}' "$RUN/evidence/serve-https-cleartext/stdout.txt")"
expect "and the server answers the next HTTPS request" curl -fs -m 10 "${resolve[@]}" "$base/ping"

# --- the health check a container runs
"$here/capture.sh" serve-https-health -- "$FUSENET" health --config "$config"
expect "fusenet health asks the HTTPS server for /ping through its certificate and exits 0" \
  test "$(cat "$RUN/evidence/serve-https-health/exit-code.txt")" = 0 \
  -a -n "$(grep 'answered /ping' "$RUN/evidence/serve-https-health/stdout.txt")"

# --- the API, the first-run line and the sign-in over HTTPS
get queue "$base/api?mode=queue&output=json&apikey=$full"
get queue-none "$base/api?mode=queue&output=json"
get root "$base/"
expect "mode=queue with the full key over HTTPS: 200 and a queue" \
  test "$(status_of serve-https-queue)" = 200 -a "$(body_of serve-https-queue | jq -r 'has("queue")')" = true
expect "mode=queue with no key over HTTPS: 403 API Key Required" \
  test "$(status_of serve-https-queue-none)" = 403 -a "$(body_of serve-https-queue-none)" = 'API Key Required'
expect "the UI sends a first run to /setup" \
  test "$(status_of serve-https-root)" = 303 -a "$(header_of serve-https-root location)" = /setup
expect "the first-run line names an https address" \
  grep -q "^fusenet: first run. Open https://127.0.0.1:$WEB_PORT/setup " "$WEB_OUT"

password='a password for https'
"$here/capture.sh" serve-https-auth -- sh -c "printf '%s\n' '$password' | '$FUSENET' auth set-password --config '$config'" > /dev/null
expect "fusenet auth set-password reaches the HTTPS server through its certificate" \
  grep -q 'the running server reloaded' "$RUN/evidence/serve-https-auth/stderr.txt"
get login -H "Origin: $base" --data-urlencode "password=$password" "$base/login"
cookie=$(grep -i '^set-cookie: fusenet_session=' "$RUN/evidence/serve-https-login/stdout.txt" | tr -d '\r')
expect "the login over HTTPS is accepted" test "$(status_of serve-https-login)" = 303
expect "its session cookie is Secure, HttpOnly and SameSite=Strict" \
  test -n "$(printf '%s' "$cookie" | grep -i 'secure' | grep -i 'httponly' | grep -i 'samesite=strict')"

# --- a pair the server cannot use stops the start
stop_web
use_pair server.pem other.key
"$here/capture.sh" serve-https-mismatch -- timeout 20 "$FUSENET" serve --config "$config" --listen "127.0.0.1:$WEB_PORT"
expect "a key of another certificate: exit 2" \
  test "$(cat "$RUN/evidence/serve-https-mismatch/exit-code.txt")" = 2
expect "the message names the key setting and the file" \
  grep -q 'the key in `tls_key_file` .*/tls/key.pem does not match the first certificate in `tls_cert_file`' \
  "$RUN/evidence/serve-https-mismatch/stderr.txt"
expect "nothing listened on the port, and the database was not opened for it" \
  test -z "$(grep -e 'listening' -e 'the default categories' "$RUN/evidence/serve-https-mismatch/stderr.txt")"
printf 'not a certificate\n' > "$tls_dir/cert.pem"
"$here/capture.sh" serve-https-nopem -- timeout 20 "$FUSENET" serve --config "$config" --listen "127.0.0.1:$WEB_PORT"
expect "a certificate file with no PEM in it: exit 2, naming the file" \
  test "$(cat "$RUN/evidence/serve-https-nopem/exit-code.txt")" = 2 \
  -a -n "$(grep 'tls_cert_file.*cert.pem holds no certificate' "$RUN/evidence/serve-https-nopem/stderr.txt")"

# --- the good pair again, so cleanup finds the server it expects
use_pair fullchain.pem server-sec1.key
start_web
expect "with the good pair back the server answers again" wait_https_ready

finish
