#!/bin/sh
# Drive the real web page in headless Chrome: the page runs its own
# `?autotest=1` flow (in Rust/WASM) and posts the result to the backend,
# which writes it to a file. Usage: web/autotest.sh [path-to-chrome]
set -eu

CHROME="${1:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
WORK="$(mktemp -d)"
PORT=18080

target/debug/pq-web --data-dir "$WORK/data" --addr "127.0.0.1:$PORT" \
  --autotest-report "$WORK/report.txt" 2>"$WORK/web.log" &
WEB=$!
sleep 2
"$CHROME" --headless=new --enable-unsafe-swiftshader --no-first-run --user-data-dir="$WORK/chrome" \
  --remote-debugging-port=19222 "http://127.0.0.1:$PORT/?autotest=1" >/dev/null 2>&1 &
BROWSER=$!

i=0
while [ ! -s "$WORK/report.txt" ] && [ "$i" -lt 90 ]; do
  sleep 2
  i=$((i + 1))
done
kill "$BROWSER" "$WEB" 2>/dev/null || true

if [ ! -s "$WORK/report.txt" ]; then
  echo "no report after 180 s; see $WORK/web.log"
  exit 1
fi
cat "$WORK/report.txt"
echo
echo "(work directory: $WORK)"
grep -q "^AUTOTEST PASS" "$WORK/report.txt"
