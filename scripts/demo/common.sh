# Sourced by up.sh, down.sh and status.sh: where the demo lives and what it is called.
DEMO_HOME=${FUSENET_DEMO_HOME:-$HOME/fusenet-demo}
STATE=$DEMO_HOME/state
PORT=8099
# This machine's address and name on the tailnet, from Tailscale itself: the repository is public,
# and they are nobody's business. The demo's weak password is reached from the tailnet only, not
# from the rest of the LAN.
LISTEN_IP=$(tailscale ip -4)
LISTEN_NAME=$(tailscale status --json --peers=false | jq -r '.Self.DNSName | rtrimstr(".")')
[ -n "$LISTEN_IP" ] && [ -n "$LISTEN_NAME" ] || { echo "the demo needs Tailscale to be up" >&2; exit 1; }
URL=http://$LISTEN_NAME:$PORT/
PASSWORD=test
# The units, in the order they start: the news server, the indexer, TVmaze, then fusenet serve.
PARTS="news indexer tvmaze web"

unit_of() { echo "fusenet-demo-$1.service"; }

# The units of the demo that systemd knows, whatever their state.
known_units() {
  systemctl --user list-units --all --plain --no-legend 'fusenet-demo-*' | awk '{print $1}'
}
