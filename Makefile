.DEFAULT_GOAL := help
.PHONY: help hooks testgrok testclaude testanthropic testai install uninstall start stop end status mcp cli build test check fmt demo crack selftest serve web web-build web-autotest assets clean

CHROME ?= /Applications/Google Chrome.app/Contents/MacOS/Google Chrome

help: ## Show this help
	@grep -E '^[a-zA-Z_-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  make %-14s %s\n", $$1, $$2}'
	@echo ""
	@echo "Variables (make start BIND=127.0.0.1 ...):"
	@echo "  BIND           address to listen on (default 0.0.0.0; 127.0.0.1 keeps it to this machine)"
	@echo "  WEB_PORT       web console port (8080)        MCP_HTTP_PORT  MCP over HTTP (8787)        MCP_PQ_PORT  PQ channel (8788)"
	@echo "  EXTRA_HOSTS    more names or addresses this machine answers to, besides loopback and Tailscale (e.g. a LAN address)"
	@echo "  SCOPE          where make install registers: local (default), user or project"
	@echo "  ARGS           arguments for make cli, e.g. ARGS=\"-p xai 'create a wallet'\""
	@echo "  CHROME         browser used by make web-autotest"

install: ## Build the server, register it with Claude Code, and print sample prompts (SCOPE=local|user|project)
	cargo build --release -p pq-mcp --bin pqmcp
	@target/release/pqmcp install --scope $(or $(SCOPE),local)

uninstall: ## Unregister from Claude Code and delete the installed copy; wallets are kept (use the same SCOPE= you installed with)
	@target/release/pqmcp uninstall --scope $(or $(SCOPE),local)

RUN := .run
# `make start` listens on every interface so it can be tested from another
# machine (BIND=127.0.0.1 keeps it local). There is no login: whoever can
# reach these ports can use every tool, including mnemonic export.
BIND ?= 0.0.0.0
WEB_PORT ?= 8080
MCP_HTTP_PORT ?= 8787
MCP_PQ_PORT ?= 8788
WEB_ADDR ?= $(BIND):$(WEB_PORT)
MCP_HTTP_ADDR ?= $(BIND):$(MCP_HTTP_PORT)
MCP_PQ_ADDR ?= $(BIND):$(MCP_PQ_PORT)
# Remote names this machine answers to: its Tailscale address and name, if
# Tailscale is running, plus anything in EXTRA_HOSTS.
TAILSCALE_IP := $(shell tailscale ip -4 2>/dev/null | head -1)
TAILSCALE_NAME := $(shell tailscale status --json 2>/dev/null | python3 -c "import sys,json; print(json.load(sys.stdin)['Self']['DNSName'].rstrip('.'))" 2>/dev/null)
REMOTE_HOSTS := $(if $(filter 127.0.0.1,$(BIND)),,$(TAILSCALE_IP) $(TAILSCALE_NAME) $(EXTRA_HOSTS))
ALLOW_HOST_ARGS := $(foreach h,$(REMOTE_HOSTS),--allow-host $(h))

# The web console runs under Supervisor (Python), installed on first use into
# a private virtualenv in .run/venv so the system Python is not touched.
SUPERVISOR := $(RUN)/venv/bin
SUPERVISOR_ENV = WEB_ADDR=$(WEB_ADDR) MCP_HTTP_ADDR=$(MCP_HTTP_ADDR) MCP_PQ_ADDR=$(MCP_PQ_ADDR) ALLOW_HOST_ARGS="$(ALLOW_HOST_ARGS)"
SUPERVISORCTL = $(SUPERVISOR_ENV) $(SUPERVISOR)/supervisorctl -c supervisord.conf

$(SUPERVISOR)/supervisord:
	@mkdir -p $(RUN)
	python3 -m venv $(RUN)/venv
	$(RUN)/venv/bin/pip install --quiet supervisor

start: build web-build $(SUPERVISOR)/supervisord ## Start the MCP server and the web backend in the background, on 0.0.0.0 (BIND=127.0.0.1 for local only); prints local and Tailscale URLs
	@# Supervisor reads addresses and options once, when it starts. So a
	@# second `make start` always begins from a clean stop: new settings and
	@# freshly built binaries take effect, and what is printed below is true.
	@if $(SUPERVISORCTL) pid >/dev/null 2>&1; then \
	  echo "already running: restarting with the current settings"; \
	  $(SUPERVISORCTL) shutdown >/dev/null; \
	  old=$$(cat $(RUN)/supervisord.pid 2>/dev/null); \
	  for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do \
	    if [ -n "$$old" ] && kill -0 "$$old" 2>/dev/null; then sleep 0.5; \
	    elif [ -S $(RUN)/supervisor.sock ]; then sleep 0.5; \
	    else break; fi; \
	    [ "$$i" = 30 ] && echo "the old supervisor is still shutting down after 15 s; if the start below fails, run make stop and try again"; \
	  done; \
	fi
	@$(SUPERVISOR_ENV) $(SUPERVISOR)/supervisord -c supervisord.conf
	@for i in 1 2 3 4 5 6 7 8 9 10; do \
	  $(SUPERVISORCTL) status pq-web | grep -q RUNNING && break; sleep 0.5; \
	done; \
	if $(SUPERVISORCTL) status pq-web | grep -q RUNNING; then \
	  echo "this machine"; \
	  echo "  web console : http://127.0.0.1:$(WEB_PORT)"; \
	  echo "  explainer   : http://127.0.0.1:$(WEB_PORT)/?page=why   (why it is quantum-safe; also on the first page)"; \
	  echo "  MCP server  : http://127.0.0.1:$(MCP_HTTP_PORT)/mcp   (PQ channel: 127.0.0.1:$(MCP_PQ_PORT))"; \
	  echo "  Claude Code : claude mcp add --transport http pqmcp-web http://127.0.0.1:$(MCP_HTTP_PORT)/mcp"; \
	  for h in $(REMOTE_HOSTS); do \
	    echo "remote, over Tailscale ($$h)"; \
	    echo "  web console : http://$$h:$(WEB_PORT)"; \
	    echo "  MCP server  : http://$$h:$(MCP_HTTP_PORT)/mcp   (PQ channel: $$h:$(MCP_PQ_PORT))"; \
	    echo "  Claude Code : claude mcp add --transport http pqmcp-web http://$$h:$(MCP_HTTP_PORT)/mcp"; \
	  done; \
	  if [ "$(BIND)" != "127.0.0.1" ]; then echo "WARNING: listening on $(BIND) with no login. Anyone who can reach these ports can use the wallets. Local only: make start BIND=127.0.0.1"; fi; \
	  echo "log: $(RUN)/web.log, stop everything with: make stop"; \
	else \
	  echo "failed to start:"; $(SUPERVISORCTL) status pq-web; tail -20 $(RUN)/web.log; exit 1; \
	fi

stop: ## Stop everything `make start` started: web backend, MCP server, supervisor
	@if [ -x $(SUPERVISOR)/supervisorctl ] && $(SUPERVISORCTL) pid >/dev/null 2>&1; then \
	  $(SUPERVISORCTL) stop pq-web; \
	  $(SUPERVISORCTL) shutdown >/dev/null && echo "stopped"; \
	else \
	  echo "not running"; \
	fi

end: stop ## Same as `make stop`

status: ## Is the web console running?
	@if [ -x $(SUPERVISOR)/supervisorctl ] && $(SUPERVISORCTL) pid >/dev/null 2>&1; then \
	  $(SUPERVISORCTL) status pq-web; \
	else \
	  echo "not running"; \
	fi

mcp: build ## Run only the MCP server, in the foreground: HTTP :8787/mcp and PQ channel :8788, on 0.0.0.0 with no login (BIND=127.0.0.1 for local only)
	@if [ "$(BIND)" != "127.0.0.1" ]; then echo "WARNING: listening on $(BIND) with no login. Anyone who can reach ports $(MCP_HTTP_PORT) and $(MCP_PQ_PORT) can use the wallets. Local only: make mcp BIND=127.0.0.1"; fi
	cargo run -q -p pq-mcp -- $(ALLOW_HOST_ARGS) serve --http-addr $(MCP_HTTP_ADDR) --pq-addr $(MCP_PQ_ADDR)

cli: build ## Chat with a model that uses the MCP tools (XAI_API_KEY, ANTHROPIC_API_KEY, OPENAI_API_KEY or MUSE_API_KEY)
	@target/debug/pq-cli chat $(ARGS)

hooks: ## Install the git pre-commit hook that refuses API keys
	@printf '%s\n' '#!/bin/sh' '# Refuse API keys. A branch from before the script existed has nothing to run.' 'if [ ! -f scripts/check-secrets.sh ]; then' '  echo "pre-commit: scripts/check-secrets.sh is missing, so nothing was checked for keys" >&2' '  exit 0' 'fi' 'exec sh scripts/check-secrets.sh' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit && echo "installed .git/hooks/pre-commit"

build: ## Build server, CLI and web backend
	cargo build --workspace

test: ## Unit and integration tests only: no API key, no network, no tokens (make testgrok is the real-model check)
	cargo test --workspace
	cd web/frontend && cargo test

testgrok: build ## One-off: a real model (Grok, XAI_API_KEY) drives the MCP tools; costs API tokens, not part of make test
	@scripts/test-ai.sh xai

testclaude: build ## One-off: the same with Claude (ANTHROPIC_API_KEY, or MYANTHROPIC_API_KEY); costs API tokens
	@scripts/test-ai.sh anthropic

testanthropic: testclaude ## Same as `make testclaude`

testai: build ## The same with another provider: make testai PROVIDER=muse|anthropic|openai|xai
	@scripts/test-ai.sh $(or $(PROVIDER),xai)

check: ## Quality gates: no API keys in tracked files, fmt, clippy -D warnings, tests
	scripts/check-secrets.sh --all
	cargo fmt --all --check
	cd web/frontend && cargo fmt --check
	cargo clippy --workspace --all-targets -- -D warnings
	cd web/frontend && cargo clippy --target wasm32-unknown-unknown -- -D warnings
	cargo test --workspace
	cd web/frontend && cargo test

fmt: ## Format everything
	cargo fmt --all
	cd web/frontend && cargo fmt

demo: build ## One full run over stdio: tools/list, create wallet, sign, verify
	cargo run -q -p pq-cli -- demo

crack: build ## Crack demos through the crack_run tool (in-process target)
	cargo run -q -p pq-cli -- crack

selftest: build ## 47-point conformance check over stdio
	cargo run -q -p pq-cli -- selftest

serve: mcp ## Same as `make mcp`

web-build: ## Build the Rust/WASM frontend (needs trunk and the wasm32 target)
	cd web/frontend && trunk build --release

web: build web-build ## Web console in the foreground, this machine only, no Supervisor (MCP server on random ports)
	cargo run -q -p pq-web

web-autotest: build web-build ## Drive the real page in headless Chrome and print its report
	@./web/autotest.sh "$(CHROME)"

clean: ## Remove build output
	cargo clean
	cd web/frontend && cargo clean

assets: ## Regenerate the page's images with xAI (needs XAI_API_KEY; prompts are saved next to each image)
	web/gen-assets.sh
