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
# Key shapes: xAI, Anthropic, OpenAI, generic bearer tokens, private key blocks.
# Also other common tokens, and NAME_API_KEY / NAME_TOKEN / NAME_SECRET
# assigned a long literal (so a key with no fixed prefix is caught where it
# is set).
SHAPES='(xai-|sk-ant-|sk-proj-|sk-)[A-Za-z0-9_-]{24,}|-----BEGIN [A-Z ]*PRIVATE KEY-----|AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{30,}|AIza[0-9A-Za-z_-]{30,}|xox[baprs]-[A-Za-z0-9-]{20,}|[A-Z][A-Z0-9_]*(API_KEY|TOKEN|SECRET)[[:space:]]*[=:][[:space:]]*["'"'"']?[A-Za-z0-9_/+-]{24,}'
if content | grep -Eq "$SHAPES"; then
  echo "check-secrets: something shaped like an API key or private key is in the $what"
  found=1
fi
# The real values, if this shell has them.
for name in XAI_API_KEY ANTHROPIC_API_KEY MYANTHROPIC_API_KEY OPENAI_API_KEY MUSE_API_KEY PQ_MCP_TOKEN; do
  eval "value=\${$name:-}"
  # The value reaches grep through a file descriptor, not as an argument,
  # so it never shows on a process command line.
  if [ "${#value}" -ge 12 ] && content | grep -Fq -f /dev/fd/3 3<<KEY
$value
KEY
  then
    echo "check-secrets: the value of \$$name is in the $what"
    found=1
  fi
done
if [ "$found" -ne 0 ]; then
  echo "check-secrets: refusing. Remove it (and rotate the key if it was ever committed)."
  exit 1
fi
