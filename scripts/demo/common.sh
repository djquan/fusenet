# Sourced by up.sh, down.sh and status.sh: where the demo lives and what it is called.
DEMO_HOME=${FUSENET_DEMO_HOME:-$HOME/fusenet-demo}
STATE=$DEMO_HOME/state
PORT=8099
# The tailnet address of fw13: the demo's weak password is reached from the tailnet only, not
# from the rest of the LAN.
LISTEN_IP=100.112.153.99
URL=http://fw13.taild6e7b.ts.net:$PORT/
PASSWORD=test
# The units, in the order they start: the news server, the indexer, TVmaze, then fusenet serve.
PARTS="news indexer tvmaze web"

unit_of() { echo "fusenet-demo-$1.service"; }

# The units of the demo that systemd knows, whatever their state.
known_units() {
  systemctl --user list-units --all --plain --no-legend 'fusenet-demo-*' | awk '{print $1}'
}
