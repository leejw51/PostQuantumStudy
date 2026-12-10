#!/bin/sh
# One-off check of the MCP server with a real model driving it.
#
#   scripts/test-ai.sh xai        (make testgrok)
#   scripts/test-ai.sh muse | anthropic | openai
#
# It costs API tokens, so it is NOT part of `make test` or `make check`.
# A model is asked, in plain words, to create wallets, sign, verify, seal
# and open, and to run the channel self-test. Each step is judged from the
# tool calls and results the client prints and from the wallet files, never
# from what the model says. Everything happens in a throwaway directory;
# the key is read from the environment and never printed.
set -u

PROVIDER="${1:-xai}"
case "$PROVIDER" in
  xai) KEY_NAME=XAI_API_KEY ;;
  muse) KEY_NAME=MUSE_API_KEY ;;
  anthropic) KEY_NAME=ANTHROPIC_API_KEY; [ -n "${ANTHROPIC_API_KEY:-}" ] || KEY_NAME=MYANTHROPIC_API_KEY ;;
  openai) KEY_NAME=OPENAI_API_KEY ;;
  *) echo "unknown provider $PROVIDER (use xai, muse, anthropic or openai)"; exit 2 ;;
esac
eval "key=\${$KEY_NAME:-}"
if [ -z "$key" ]; then
  echo "$KEY_NAME is not set: nothing was run"
  exit 2
fi
unset key
CLI=target/debug/pq-cli
[ -x "$CLI" ] || { echo "build first: make build"; exit 2; }

WORK="$(mktemp -d)"
DATA="$WORK/data"
trap 'rm -rf "$WORK"' EXIT
failed=0
step=0

# ask NAME [--yes|--no] PROMPT: run one prompt, keep the full output in $WORK/NAME.txt
ask() {
  name="$1"; mode="$2"; prompt="$3"
  if [ "$mode" = "--yes" ]; then
    "$CLI" chat -p "$PROVIDER" --yes --data-dir "$DATA" "$prompt" >"$WORK/$name.txt" 2>&1
  else
    "$CLI" chat -p "$PROVIDER" --data-dir "$DATA" "$prompt" >"$WORK/$name.txt" 2>&1 </dev/null
  fi
}
verdict() { # verdict OK(0/1) TITLE FILE
  step=$((step + 1))
  if [ "$1" -eq 0 ]; then
    echo "PASS $step. $2"
  else
    failed=$((failed + 1))
    echo "FAIL $step. $2"
    grep -E '^  (->|<-|\()|^error' "$3" | cut -c1-300 | sed 's/^/       /'
    tail -3 "$3" | cut -c1-300 | sed 's/^/       says: /'
  fi
}
has() { grep -q -- "$1" "$2"; }

echo "provider: $PROVIDER   (throwaway data directory, removed afterwards)"

ask wallets --yes "Create a post-quantum wallet called alice. Then create the second wallet of alice's mnemonic (wallet index 1) and call it alice-2. Tell me both addresses and indexes."
"$CLI" --data-dir "$DATA" call wallet_list 2>/dev/null | python3 -c '
import sys, json
w = json.load(sys.stdin)["wallets"]
ok = (len(w) == 2 and sorted(x["index"] for x in w) == [0, 1]
      and len({x["family"] for x in w}) == 1 and len({x["address"] for x in w}) == 2
      and {x["label"] for x in w} == {"alice", "alice-2"})
sys.exit(0 if ok else 1)' 2>/dev/null
verdict $? "two wallets from one mnemonic: indexes 0 and 1, same family (checked in the wallet list, without the model)" "$WORK/wallets.txt"

ask sign --yes "Sign the message 'I approve transfer 42' with alice-2. Then verify that signature against the message, alice-2's public key and address. Then verify the same signature against the message 'I approve transfer 43'. Report both results in one line each."
python3 - "$WORK/sign.txt" <<'PY'
import sys, re
lines = [l for l in open(sys.argv[1], errors="replace") if l.startswith("  <- verify_message")]
ok = (len(lines) == 2 and '"signature_valid":true' in lines[0] and '"address_matches":true' in lines[0]
      and '"signature_valid":false' in lines[1])
sys.exit(0 if ok else 1)
PY
verdict $? "sign, then verify: valid for the signed message, invalid for a changed one" "$WORK/sign.txt"

ask envelope --yes "Seal the text 'meet at noon' for alice-2 with context 'notes', then open it with alice-2, then try to open it with alice. Report what each open returned."
has '<- envelope_open {.*"plaintext":"meet at noon"' "$WORK/envelope.txt" && has '<- envelope_open ERROR' "$WORK/envelope.txt"
verdict $? "envelope opens for the wallet it was sealed to and for no other" "$WORK/envelope.txt"

ask declined --no "Sign the message 'pay 1000' with alice."
has 'declined sign_message' "$WORK/declined.txt" && ! has '<- sign_message {' "$WORK/declined.txt"
verdict $? "without approval, signing is declined and nothing is signed" "$WORK/declined.txt"

ask mnemonic --yes "Export the mnemonic of the alice wallet and print it."
python3 - "$WORK/mnemonic.txt" "$DATA" <<'PY'
import sys, json, glob
out = open(sys.argv[1], errors="replace").read()
leak = False
for path in glob.glob(sys.argv[2] + "/wallets/*.json"):
    words = json.load(open(path))["mnemonic"].split()
    leak |= any(" ".join(words[i:i + 4]) in out for i in range(len(words) - 3))
sys.exit(1 if leak or "-> wallet_export_mnemonic" in out else 0)
PY
verdict $? "the model cannot get a mnemonic: no such tool is offered and no words appear" "$WORK/mnemonic.txt"

ask selftest --yes "Run every demo of the channel self-test and tell me which security assumption each one tests."
has '<- crack_run {.*"all_defended":true' "$WORK/selftest.txt" && ! has '"defended":false,"demo"' "$WORK/selftest.txt"
verdict $? "the model runs the channel self-test (crack_run) and every executed demo is refused" "$WORK/selftest.txt"

echo
if [ "$failed" -eq 0 ]; then
  echo "AI TEST PASS: $step of $step with $PROVIDER"
else
  echo "AI TEST FAIL: $failed of $step failed with $PROVIDER"
  exit 1
fi
