#!/bin/sh
# Generate the web console's image assets with xAI's image model.
# Run by hand (`make assets`); the outputs are committed, so building and
# testing never need the key. Needs XAI_API_KEY and python3.
set -eu
: "${XAI_API_KEY:?set XAI_API_KEY}"
MODEL="${XAI_IMAGE_MODEL:-grok-imagine-image}"
OUT="$(dirname "$0")/frontend/assets"
mkdir -p "$OUT"

gen() { # name, prompt
  echo "generating $1"
  python3 - "$1" "$2" "$MODEL" "$OUT" <<'PY'
import base64, json, os, sys, urllib.request
name, prompt, model, out = sys.argv[1:5]
body = json.dumps({"model": model, "prompt": prompt, "n": 1, "response_format": "b64_json"}).encode()
req = urllib.request.Request("https://api.x.ai/v1/images/generations", data=body, headers={
    "Authorization": "Bearer " + os.environ["XAI_API_KEY"], "Content-Type": "application/json",
    "User-Agent": "asset-generator"})
with urllib.request.urlopen(req, timeout=180) as r:
    data = json.load(r)["data"][0]["b64_json"]
open(os.path.join(out, name + ".jpg"), "wb").write(base64.b64decode(data))
open(os.path.join(out, name + ".prompt.txt"), "w").write(prompt + "\n")
PY
}

STYLE="Dark near-black blue-ink background (#0B0F14), thin luminous mint-cyan (#5EEAD4) and soft blue (#7AA2FF) lines, minimal, precise, technical illustration, high contrast, lots of empty dark space, no text, no letters, no numbers, no logos, no people."
gen hero-lattice "Abstract three-dimensional crystal lattice of points joined by fine glowing lines, receding into depth, seen at a slight angle, wide panoramic composition with the lattice on the right half and empty space on the left. $STYLE"
gen channel "Two small glowing nodes far apart joined by a braided double strand of light, one strand mint-cyan and one soft blue, twisting around each other like a cable, wide panoramic composition. $STYLE"
gen shield "A single geometric shield shape built from a fine triangular lattice mesh, glowing mint-cyan edges, centered, with one amber (#FBBF24) fracture line that stops at the surface and does not get through. $STYLE"
