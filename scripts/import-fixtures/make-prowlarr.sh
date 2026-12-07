#!/usr/bin/env bash
# Makes the backup zip of fixtures/import/prowlarr/ with a real Prowlarr 3.1.0.5799: it starts the
# container, adds indexers and apps through Prowlarr's own API, has Prowlarr make a backup, and
# downloads it from Prowlarr's own address. Every key and address in it is a test value.
#
#   cargo build -p fusenet-testserver --example serve-indexer
#   scripts/import-fixtures/make-prowlarr.sh fixtures/import/prowlarr
#
# The indexers point at two `serve-indexer` examples (a real Newznab server that fusenet's tests
# use) and a 20-line Torznab stub, because Prowlarr tests an indexer before it keeps it; its
# applications are a real Sonarr and a real Radarr, because Prowlarr tests those too. Lidarr and
# Mylar have their sync off, which Prowlarr does not test. Everything runs in containers pinned by
# digest on the host network, and is removed when this ends. `DOCKER` names the command that runs
# Docker (default: `docker`, else `sudo -n docker`).
set -euo pipefail
out=${1:?usage: make-prowlarr.sh OUT_DIR}
here=$(cd "$(dirname "$0")" && pwd)
root=$(git -C "$here" rev-parse --show-toplevel)
indexer=${CARGO_TARGET_DIR:-$root/target}/debug/examples/serve-indexer
[ -x "$indexer" ] || { echo "build it first: cargo build -p fusenet-testserver --example serve-indexer" >&2; exit 2; }
out=$(mkdir -p "$out" && cd "$out" && pwd)

PROWLARR=lscr.io/linuxserver/prowlarr@sha256:5411875d60114c4cedeb0a681b531da790b22e1901d7b15563a742dccea6e628
SONARR=lscr.io/linuxserver/sonarr@sha256:8f4571cb63ab8f187723a0aa23c9346f5d12b85352e864267e1885ccbafca535
RADARR=lscr.io/linuxserver/radarr@sha256:77dff080a4596fc5d13ed3af0753aa34747d7b600b8d7b831b6f5bb9e1cbeb9b
if [ -n "${DOCKER:-}" ]; then docker_cmd=($DOCKER)
elif docker info > /dev/null 2>&1; then docker_cmd=(docker)
else docker_cmd=(sudo -n docker); fi
dk() { "${docker_cmd[@]}" "$@"; }

work=$(mktemp -d)
pids=()
containers=()
cleanup() {
  [ ${#pids[@]} -eq 0 ] || kill "${pids[@]}" 2> /dev/null || true
  [ ${#containers[@]} -eq 0 ] || dk rm -f -v "${containers[@]}" > /dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

prowlarr_key=abcdef0123456789abcdef0123456789
sonarr_key=sonarrkey0123456789abcdef0123456
radarr_key=radarrkey0123456789abcdef0123456
key_a=fakeindexerkeyA0000000000000000a
key_b=fakeindexerkeyB1111111111111111b

# --- the indexers Prowlarr will talk to
"$indexer" --api-key "$key_a" --movies 3 --albums 2 > "$work/a.out" 2> "$work/a.err" &
pids+=($!)
"$indexer" --api-key "$key_b" --api-path /nzbapi --show Other > "$work/b.out" 2> "$work/b.err" &
pids+=($!)
cat > "$work/torznab.py" << 'PY'
import http.server

CAPS = b'<?xml version="1.0"?><caps><server title="Fake Torznab"/><limits max="100" default="50"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,season,ep"/></searching><categories><category id="5000" name="TV"><subcat id="5040" name="TV/HD"/></category></categories></caps>'
FEED = b'<?xml version="1.0"?><rss version="2.0" xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><title>Fake Torznab</title><item><title>Show.S01E01.1080p.WEB-DL</title><guid>https://127.0.0.1/t/1</guid><link>https://127.0.0.1/t/1.torrent</link><pubDate>Mon, 01 Jan 2024 00:00:00 +0000</pubDate><size>1000000</size><enclosure url="https://127.0.0.1/t/1.torrent" length="1000000" type="application/x-bittorrent"/><category>5040</category><torznab:attr name="category" value="5040"/><torznab:attr name="seeders" value="10"/><torznab:attr name="peers" value="12"/><torznab:attr name="infohash" value="0123456789abcdef0123456789abcdef01234567"/></item></channel></rss>'

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = CAPS if "t=caps" in self.path else FEED
        self.send_response(200)
        self.send_header("Content-Type", "application/xml")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass

http.server.HTTPServer(("127.0.0.1", 18110), Handler).serve_forever()
PY
python3 -I "$work/torznab.py" &
pids+=($!)
for _ in $(seq 50); do
  [ -s "$work/a.out" ] && [ -s "$work/b.out" ] && break
  sleep 0.2
done
port_a=$(sed -n 's/^listening 127.0.0.1:\([0-9]*\)$/\1/p' "$work/a.out")
port_b=$(sed -n 's/^listening 127.0.0.1:\([0-9]*\)$/\1/p' "$work/b.out")
[ -n "$port_a" ] && [ -n "$port_b" ] || { echo "the fake indexers did not start" >&2; exit 1; }

# --- the apps and Prowlarr, each with the key written in its config.xml
start() { # NAME IMAGE PORT KEY BRANCH
  local name=$1 image=$2 port=$3 key=$4 branch=$5
  mkdir -p "$work/$name"
  cat > "$work/$name/config.xml" << XML
<Config>
  <BindAddress>*</BindAddress>
  <Port>$port</Port>
  <ApiKey>$key</ApiKey>
  <AuthenticationMethod>None</AuthenticationMethod>
  <AuthenticationRequired>DisabledForLocalAddresses</AuthenticationRequired>
  <LogLevel>info</LogLevel>
  <UpdateMechanism>Docker</UpdateMechanism>
  <Branch>$branch</Branch>
</Config>
XML
  dk run -d --name "fusenet-import-fixture-$name" --network host -e PUID="$(id -u)" -e PGID="$(id -g)" -e TZ=UTC \
    -v "$work/$name:/config" "$image" > /dev/null
  containers+=("fusenet-import-fixture-$name")
}
start prowlarr "$PROWLARR" 19696 "$prowlarr_key" master
start sonarr "$SONARR" 18989 "$sonarr_key" main
start radarr "$RADARR" 17878 "$radarr_key" master
wait_for() { # PORT KEY API
  for _ in $(seq 90); do
    curl -fs -m 3 -o /dev/null -H "X-Api-Key: $2" "http://127.0.0.1:$1$3/system/status" && return 0
    sleep 2
  done
  echo "nothing answered on port $1" >&2
  return 1
}
wait_for 19696 "$prowlarr_key" /api/v1
wait_for 18989 "$sonarr_key" /api/v3
wait_for 17878 "$radarr_key" /api/v3

# --- add what a person would, through Prowlarr's API
python3 -I - "$port_a" "$port_b" "$key_a" "$key_b" "$prowlarr_key" "$sonarr_key" "$radarr_key" << 'PY'
import json
import sys
import urllib.error
import urllib.request

port_a, port_b, key_a, key_b, prowlarr_key, sonarr_key, radarr_key = sys.argv[1:]
base = "http://127.0.0.1:19696/api/v1"


def call(method, path, body=None):
    request = urllib.request.Request(
        base + path,
        method=method,
        data=None if body is None else json.dumps(body).encode(),
        headers={"X-Api-Key": prowlarr_key, "Content-Type": "application/json"},
    )
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            text = response.read()
            return json.loads(text) if text else None
    except urllib.error.HTTPError as error:
        sys.exit("%s %s: %s %s" % (method, path, error.code, error.read().decode()))


def schema_of(path, implementation, name=None):
    for entry in call("GET", path):
        if entry["implementation"] == implementation and (name is None or entry["name"] == name):
            return json.loads(json.dumps(entry))
    sys.exit("no %s %s in %s" % (implementation, name, path))


def fill(entry, **fields):
    for field in entry["fields"]:
        if field["name"] in fields:
            field["value"] = fields[field["name"]]
    return entry


tag = call("POST", "/tag", {"label": "usenet"})

geek = schema_of("/indexer/schema", "Newznab", "Generic Newznab")
geek.update(name="Fake Geek", priority=10, tags=[tag["id"]], appProfileId=1)
fill(geek, baseUrl="http://127.0.0.1:" + port_a, apiPath="/api", apiKey=key_a, additionalParameters="&extended=1",
     **{"baseSettings.queryLimit": 100, "baseSettings.grabLimit": 20, "baseSettings.limitsUnit": 0})
call("POST", "/indexer?forceSave=false", geek)

temp = schema_of("/indexer/schema", "Newznab", "Generic Newznab")
temp.update(name="Fake Temp", appProfileId=1)
fill(temp, baseUrl="http://127.0.0.1:" + port_a, apiPath="/api", apiKey=key_a)
temp_id = call("POST", "/indexer?forceSave=false", temp)["id"]

other = schema_of("/indexer/schema", "Newznab", "Generic Newznab")
other.update(name="Fake Other", priority=40, enable=False, appProfileId=1)
fill(other, baseUrl="http://127.0.0.1:" + port_b, apiPath="/nzbapi", apiKey=key_b,
     **{"baseSettings.queryLimit": 50, "baseSettings.limitsUnit": 1, "baseSettings.queryTimeout": 30})
call("POST", "/indexer?forceSave=false", other)

nzbgeek = schema_of("/indexer/schema", "Newznab", "NZBgeek")
nzbgeek["appProfileId"] = 1
fill(nzbgeek, baseUrl="http://127.0.0.1:" + port_a, apiPath="/api", apiKey=key_a)
call("POST", "/indexer?forceSave=false", nzbgeek)

nzbindex = schema_of("/indexer/schema", "NzbIndex")
nzbindex["appProfileId"] = 1
call("POST", "/indexer?forceSave=true", nzbindex)

torznab = schema_of("/indexer/schema", "Torznab")
torznab.update(name="Fake Torznab", appProfileId=1)
fill(torznab, baseUrl="http://127.0.0.1:18110", apiPath="/api", apiKey="torzkey0123456789abcdef01234567")
call("POST", "/indexer?forceSave=false", torznab)

call("DELETE", "/indexer/%d" % temp_id)


def application(implementation, name, url, key, level, prowlarr_url):
    entry = schema_of("/applications/schema", implementation)
    entry.update(name=name, syncLevel=level)
    fill(entry, prowlarrUrl=prowlarr_url, baseUrl=url, apiKey=key)
    call("POST", "/applications?forceSave=false", entry)


# Prowlarr tests an application that syncs, so these two are the real ones; the others sync nothing.
application("Lidarr", "Lidarr", "http://lidarr:8686", "lidarrkey0123456789abcdef0123456", "disabled", "http://prowlarr:9696")
application("Mylar", "Mylar", "http://mylar:8090", "mylarkey0123456789abcdef01234567", "disabled", "http://prowlarr:9696")
application("Sonarr", "Sonarr", "http://127.0.0.1:18989", sonarr_key, "fullSync", "http://127.0.0.1:19696")
application("Radarr", "Radarr 4K", "http://127.0.0.1:17878", radarr_key, "addOnly", "http://127.0.0.1:19696")

call("POST", "/command", {"name": "Backup"})
PY

# --- the backup Prowlarr made, from Prowlarr's own address
name=
for _ in $(seq 60); do
  name=$(curl -fs -m 5 -H "X-Api-Key: $prowlarr_key" http://127.0.0.1:19696/api/v1/system/backup |
    python3 -I -c 'import json,sys; b = json.load(sys.stdin); print(b[0]["name"] if b else "")')
  [ -n "$name" ] && break
  sleep 1
done
[ -n "$name" ] || { echo "Prowlarr made no backup" >&2; exit 1; }
curl -fs -m 60 -H "X-Api-Key: $prowlarr_key" -o "$out/$name" "http://127.0.0.1:19696/backup/manual/$name"
echo "wrote $out/$name"
