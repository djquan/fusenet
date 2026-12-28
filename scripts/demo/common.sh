# Sourced by the demo's scripts: where the demo lives and what it is called. A second demo runs beside
# the first with a FUSENET_DEMO_HOME, a FUSENET_DEMO_UNITS, a FUSENET_DEMO_PORT and, for
# screenshots.sh, a FUSENET_DEMO_CHROME_PORT of its own, the same for every script.
DEMO_HOME=${FUSENET_DEMO_HOME:-$HOME/fusenet-demo}
UNITS=${FUSENET_DEMO_UNITS:-fusenet-demo}
# systemctl treats some arguments as patterns, even when the shell quotes them.
if [[ ! $UNITS =~ ^[a-zA-Z0-9_.:][a-zA-Z0-9_.:-]*$ ]]; then
  echo "invalid FUSENET_DEMO_UNITS service name prefix" >&2
  exit 1
fi
PORT=${FUSENET_DEMO_PORT:-8099}
CHROME_PORT=${FUSENET_DEMO_CHROME_PORT:-9339}
STATE=$DEMO_HOME/state
# What the demo's phone was sent, a line of JSON for each message, and the page that shows it.
MESSAGES=$STATE/phone.jsonl
PHONE_PORT=$((PORT + 1))
# This machine's address and name on the tailnet, from Tailscale itself: the repository is public,
# and they are nobody's business. The demo's weak password is reached from the tailnet only, not
# from the rest of the LAN.
LISTEN_IP=$(tailscale ip -4)
LISTEN_NAME=$(tailscale status --json --peers=false | jq -r '.Self.DNSName | rtrimstr(".")')
[ -n "$LISTEN_IP" ] && [ -n "$LISTEN_NAME" ] || { echo "the demo needs Tailscale to be up" >&2; exit 1; }
URL=http://$LISTEN_NAME:$PORT/
PHONE_URL=http://$LISTEN_NAME:$PHONE_PORT/
PASSWORD=test
# The units, in the order they start: the news server, the two indexers, TVmaze, TMDB, Pushover, the
# page of what the phone was sent, then fusenet serve.
PARTS="news indexer indexer2 tvmaze tmdb pushover phone web"

unit_of() { echo "$UNITS-$1.service"; }

# A test or another demo can share our prefix. Ask only for the services we start.
known_units() {
  local part
  local -a units=()
  for part in $PARTS; do
    units+=("$(unit_of "$part")")
  done
  systemctl --user list-units --all --plain --no-legend "${units[@]}" | awk '{print $1}'
}

# A ping can come from an earlier demo. Check the service's own socket before
# sending credentials or adding titles, even if two launches raced.
owns_port() {
  local pid
  pid=$(systemctl --user show "$(unit_of "$1")" --property=MainPID --value) || return 1
  [[ $pid =~ ^[1-9][0-9]*$ ]] || return 1
  ss -H -ltnp "src $LISTEN_IP and sport = :$2" | grep -F "pid=$pid," > /dev/null
}

# sign_in URL PASSWORD: prints the session cookie it gets, if any. URL has no `/` at its end.
sign_in() {
  curl -si -m 20 -H "Origin: $1" --data-urlencode "password=$2" "$1/login" |
    sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1
}

# wait_until SECONDS COMMAND...: runs COMMAND until it succeeds, or fails after SECONDS.
wait_until() {
  local end=$((SECONDS + $1))
  shift
  until "$@" > /dev/null 2>&1; do
    [ "$SECONDS" -ge "$end" ] && return 1
    sleep 0.5
  done
}

# holds N PATTERN: at least N files below the state are of PATTERN, a pattern of find's -path.
holds() { [ "$(find "$STATE" -path "$STATE/$2" -type f | wc -l)" -ge "$1" ]; }
