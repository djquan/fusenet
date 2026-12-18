# Sourced by the journeys that drive a browser (serve-ui). A headless Chrome, spoken to over the
# DevTools protocol by crates/fusenet-cli/tests/browser/drive.mjs: the same driver as the tests of
# the UI, one JSON command a line on its stdin and one JSON answer a line on its stdout. Nothing is
# installed: it needs Chrome (google-chrome, chromium) and Node 22 or later, whose WebSocket it uses.

# browser_start WIDTH HEIGHT SCHEME: starts the browser. Fails, saying why on stderr, when there is
# no Chrome or no Node 22 to start. SCHEME is light or dark.
browser_start() {
  local chrome node version port pipes
  chrome=${FUSENET_CHROME:-}
  [ -n "$chrome" ] || chrome=$(command -v google-chrome || command -v google-chrome-stable || command -v chromium || command -v chromium-browser) \
    || { echo "no Chrome on the PATH" >&2; return 1; }
  node=$(command -v node) || { echo "no node on the PATH" >&2; return 1; }
  version=$("$node" --version | sed 's/^v\([0-9]*\).*/\1/')
  [ "${version:-0}" -ge 22 ] || { echo "node $version is older than 22, which has no WebSocket" >&2; return 1; }
  port=$(free_port) || return 1
  # macOS ships Bash 3.2, without coproc. Unlink the two private pipes once open.
  pipes=$(mktemp -d "$RUN/browser.XXXXXX") || return 1
  mkfifo "$pipes/in" "$pipes/out" || return 1
  {
    "$node" "$ROOT/crates/fusenet-cli/tests/browser/drive.mjs" \
      "$(jq -nc --arg chrome "$chrome" --argjson port "$port" --argjson w "$1" --argjson h "$2" --arg scheme "$3" \
        '{chrome: $chrome, port: $port, width: $w, height: $h, scheme: $scheme}')" 2> "$RUN/evidence/browser.err"
  } < "$pipes/in" > "$pipes/out" &
  DRIVER_PID=$!
  exec 7> "$pipes/in" 8< "$pipes/out"
  DRIVER=(8 7)
  unlink "$pipes/in"
  unlink "$pipes/out"
  rmdir "$pipes"
  local ready
  read -r -t 60 ready <&"${DRIVER[0]}" || { echo "the browser did not start: $(cat "$RUN/evidence/browser.err")" >&2; return 1; }
  BROWSER_VERSION=$(jq -r .value <<< "$ready")
}

# b JSON: runs one command of the driver and prints its value. Fails, with the driver's error on
# stderr, when the command did.
b() {
  local reply
  printf '%s\n' "$1" >&"${DRIVER[1]}"
  read -r -t 130 reply <&"${DRIVER[0]}" || { echo "the browser did not answer: $1" >&2; return 1; }
  jq -r 'if .ok then (.value | if type == "string" then . else tojson end) else (.error | halt_error(1)) end' <<< "$reply"
}

b_goto() { b "$(jq -nc --arg url "$1" '{cmd: "goto", url: $url}')"; }
b_eval() { b "$(jq -nc --arg expr "$1" '{cmd: "eval", expr: $expr}')"; }
b_click() { b "$(jq -nc --arg selector "$1" '{cmd: "click", selector: $selector}')"; }
b_wait() { b "$(jq -nc --arg expr "$1" --argjson seconds "${2:-10}" '{cmd: "waitFor", expr: $expr, timeoutMs: ($seconds * 1000)}')"; }
b_shot() { b "$(jq -nc --arg path "$1" '{cmd: "screenshot", path: $path}')"; }
b_scheme() { b "$(jq -nc --arg value "$1" '{cmd: "scheme", value: $value}')"; }
b_viewport() { b "$(jq -nc --argjson w "$1" --argjson h "$2" --argjson mobile "${3:-false}" '{cmd: "viewport", width: $w, height: $h, mobile: $mobile}')"; }
# b_files SELECTOR PATHS_JSON: chooses files in the first file input that matches, as the picker does.
b_files() { b "$(jq -nc --arg selector "$1" --argjson paths "$2" '{cmd: "files", selector: $selector, paths: $paths}')"; }
# b_drag PHASE PATHS_JSON: a drag of files over the page (dragEnter, dragOver or drop).
b_drag() { b "$(jq -nc --arg phase "$1" --argjson paths "$2" '{cmd: "drag", phase: $phase, paths: $paths, x: 700, y: 500}')"; }
b_problems() { b '{"cmd": "problems"}'; }
# b_confirm: waits for the page's confirmation dialog and says yes to it. b_decline says no.
# A native confirm is not accepted: the driver lists it under `dialogs` in b_problems.
b_confirm() { b_wait "document.getElementById('confirm')?.open === true" 10 > /dev/null && b_click "#confirm button[value=yes]" > /dev/null && b_wait "document.getElementById('confirm')?.open !== true" 10 > /dev/null; }
b_decline() { b_wait "document.getElementById('confirm')?.open === true" 10 > /dev/null && b_click "#confirm button[value=no]" > /dev/null && b_wait "document.getElementById('confirm')?.open !== true" 10 > /dev/null; }

# list_shots NAME URL EDIT ADD DIR: the screenshots of a page that lists items, with each form
# behind a toggle: the page as it loads, and with the form of the item EDIT names open and the box
# ADD names open (both are <details> selectors), at 1280 and 2000 wide and on a phone, light and
# dark, in DIR as NAME-<closed|open>-<desktop|wide|phone>-<light|dark>.png.
list_shots() {
  local name=$1 url=$2 edit=$3 add=$4 dir=$5 state scheme size label w h mobile
  mkdir -p "$dir"
  for state in closed open; do
    b_viewport 1280 800 false > /dev/null
    b_goto "$url" > /dev/null
    if [ "$state" = open ]; then
      b_click "$edit > summary" > /dev/null
      b_click "$add > summary" > /dev/null
    fi
    for scheme in light dark; do
      b_scheme "$scheme" > /dev/null
      for size in "desktop 1280 800 false" "wide 2000 800 false" "phone 390 844 true"; do
        read -r label w h mobile <<< "$size"
        [ "$state" = open ] && { [ "$mobile" = true ] && h=3000 || h=1500; }
        b_viewport "$w" "$h" "$mobile" > /dev/null
        b_eval "new Promise((done) => setTimeout(done, 400))" > /dev/null # the colours of a new scheme fade in
        b_shot "$dir/$name-$state-$label-$scheme.png" > /dev/null
      done
    done
  done
  b_scheme light > /dev/null
  b_viewport 1280 800 false > /dev/null
}

# browser_stop: tells the driver to quit, which closes Chrome.
browser_stop() {
  printf '%s\n' '{"cmd": "quit"}' >&"${DRIVER[1]}" 2> /dev/null
  exec 7>&- 8<&-
  wait "$DRIVER_PID" 2> /dev/null
}
