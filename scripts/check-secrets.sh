#!/bin/sh
# Refuse to let an API key into the repository.
#
#   scripts/check-secrets.sh            check what is staged for commit
#   scripts/check-secrets.sh --all      check every tracked file
#
# It looks for the usual key shapes, and for the literal values of the
# *_API_KEY variables in this shell (without ever printing them).
# Installed as a pre-commit hook by `make hooks`; also part of `make check`.
set -eu

if [ "${1:-}" = "--all" ]; then
  content() { git grep -I -h -e '' -- . ':!web/frontend/vendor' ':!Cargo.lock' 2>/dev/null || true; }
  what="tracked files"
else
  content() { git diff --cached --no-color -U0 -- . ':!web/frontend/vendor' ':!Cargo.lock' | grep '^+' || true; }
  what="staged changes"
fi

found=0
# The text to search is saved once in a private temporary file. It is what
# is about to be committed, not a key; keys reach grep on standard input.
WORK="$(mktemp)"
trap 'rm -f "$WORK"' EXIT
content >"$WORK"

# Key shapes with a fixed prefix: xAI, Anthropic, OpenAI, AWS, GitHub, Google,
# Slack, and private key blocks.
SHAPES='(xai-|sk-ant-|sk-proj-|sk-)[A-Za-z0-9_-]{24,}|-----BEGIN [A-Z ]*PRIVATE KEY-----|AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{30,}|AIza[0-9A-Za-z_-]{30,}|xox[baprs]-[A-Za-z0-9-]{20,}'
if grep -Eq "$SHAPES" "$WORK"; then
  echo "check-secrets: something shaped like an API key or private key is in the $what"
  found=1
fi
# A name that says key, token, secret or password, assigned a long literal:
# TOKEN=..., "MY_API_KEY": "...", aws_secret_access_key = ... (any case).
# To spare ordinary code, the value must hold a digit and no slash, so a
# path or a function name is not taken for a key.
ASSIGNED='[A-Za-z0-9_]*(api_?key|token|secret|passw(or)?d|access_key)[A-Za-z0-9_]*["'"'"']?[[:space:]]*[=:][[:space:]]*["'"'"']?[A-Za-z0-9_+.-]{24,}'
if grep -Eio "$ASSIGNED" "$WORK" | grep -Eq '[=:][[:space:]]*["'"'"']?[A-Za-z_+.-]*[0-9]'; then
  echo "check-secrets: a key, token, secret or password is assigned a long literal value in the $what"
  found=1
fi
# The real values, if this shell has them. `printf` is part of the shell, so
# the value goes down a pipe: never on a command line, never in a file.
for name in XAI_API_KEY ANTHROPIC_API_KEY MYANTHROPIC_API_KEY OPENAI_API_KEY MUSE_API_KEY PQ_MCP_TOKEN; do
  eval "value=\${$name:-}"
  if [ "${#value}" -ge 12 ] && printf '%s\n' "$value" | grep -Fq -f - "$WORK"; then
    echo "check-secrets: the value of \$$name is in the $what"
    found=1
  fi
done
if [ "$found" -ne 0 ]; then
  echo "check-secrets: refusing. Remove it (and rotate the key if it was ever committed)."
  exit 1
fi
