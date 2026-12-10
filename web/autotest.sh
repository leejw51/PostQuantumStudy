#!/bin/sh
# Drive the real web page in headless Chrome: the page runs its own
# `?autotest=1` flow (in Rust/WASM) and posts the result to the backend,
# which writes it to a file. Usage: web/autotest.sh [path-to-chrome]
#
# Everything is throwaway: a temporary data directory, free ports, and both
# processes are stopped however this script ends.
set -eu

CHROME="${1:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
if [ ! -x "$CHROME" ]; then
  echo "browser not found: $CHROME"
  echo "pass its path: make web-autotest CHROME=/path/to/chrome"
  exit 1
fi
if [ ! -x target/debug/pq-web ] || [ ! -f web/frontend/dist/index.html ]; then
  echo "build first: make build web-build"
  exit 1
fi

WORK="$(mktemp -d)"
WEB=""
BROWSER=""
cleanup() {
  [ -n "$BROWSER" ] && kill "$BROWSER" 2>/dev/null || true
  [ -n "$WEB" ] && kill "$WEB" 2>/dev/null || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# Two free ports, so a stale run or another program cannot be in the way.
free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
}
PORT="$(free_port)"
DEBUG_PORT="$(free_port)"

target/debug/pq-web --data-dir "$WORK/data" --addr "127.0.0.1:$PORT" \
  --autotest-report "$WORK/report.txt" 2>"$WORK/web.log" &
WEB=$!

# Wait until the backend answers instead of sleeping a fixed time.
i=0
until curl -s -o /dev/null "http://127.0.0.1:$PORT/api/status"; do
  i=$((i + 1))
  if [ "$i" -gt 100 ] || ! kill -0 "$WEB" 2>/dev/null; then
    echo "the backend did not start; see $WORK/web.log"
    exit 1
  fi
  sleep 0.2
done

"$CHROME" --headless=new --enable-unsafe-swiftshader --no-first-run --user-data-dir="$WORK/chrome" \
  --remote-debugging-port="$DEBUG_PORT" "http://127.0.0.1:$PORT/?autotest=1" >/dev/null 2>&1 &
BROWSER=$!

i=0
while [ ! -s "$WORK/report.txt" ] && [ "$i" -lt 90 ]; do
  if ! kill -0 "$BROWSER" 2>/dev/null; then
    echo "the browser exited before reporting; see $WORK/web.log"
    exit 1
  fi
  sleep 2
  i=$((i + 1))
done

if [ ! -s "$WORK/report.txt" ]; then
  echo "no report after 180 s; see $WORK/web.log"
  exit 1
fi
cat "$WORK/report.txt"
echo
echo "(work directory: $WORK)"
grep -q "^AUTOTEST PASS" "$WORK/report.txt"
