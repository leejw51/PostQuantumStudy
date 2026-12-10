.DEFAULT_GOAL := help
.PHONY: help install uninstall start stop end status mcp cli build test check fmt demo crack selftest serve web web-build web-autotest assets clean

CHROME ?= /Applications/Google Chrome.app/Contents/MacOS/Google Chrome

help: ## Show this help
	@grep -E '^[a-zA-Z_-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  make %-14s %s\n", $$1, $$2}'

install: ## Build the server, register it with Claude Code, and print sample prompts (SCOPE=local|user|project)
	cargo build --release -p pq-mcp --bin pqmcp
	@target/release/pqmcp install --scope $(or $(SCOPE),local)

uninstall: ## Unregister from Claude Code and delete the installed copy (wallets are kept)
	@target/release/pqmcp uninstall --scope $(or $(SCOPE),local)

RUN := .run
WEB_ADDR ?= 127.0.0.1:8080

# The web console runs under Supervisor (Python), installed on first use into
# a private virtualenv in .run/venv so the system Python is not touched.
SUPERVISOR := $(RUN)/venv/bin
SUPERVISORCTL = WEB_ADDR=$(WEB_ADDR) $(SUPERVISOR)/supervisorctl -c supervisord.conf

$(SUPERVISOR)/supervisord:
	@mkdir -p $(RUN)
	python3 -m venv $(RUN)/venv
	$(RUN)/venv/bin/pip install --quiet supervisor

start: build web-build $(SUPERVISOR)/supervisord ## Start the web console in the background (http://127.0.0.1:8080, or WEB_ADDR=host:port)
	@if $(SUPERVISORCTL) pid >/dev/null 2>&1; then \
	  $(SUPERVISORCTL) start pq-web >/dev/null; \
	else \
	  WEB_ADDR=$(WEB_ADDR) $(SUPERVISOR)/supervisord -c supervisord.conf; \
	fi
	@for i in 1 2 3 4 5 6 7 8 9 10; do \
	  $(SUPERVISORCTL) status pq-web | grep -q RUNNING && break; sleep 0.5; \
	done; \
	if $(SUPERVISORCTL) status pq-web | grep -q RUNNING; then \
	  echo "web console: http://$(WEB_ADDR)  (log: $(RUN)/web.log, stop with: make stop)"; \
	else \
	  echo "failed to start:"; $(SUPERVISORCTL) status pq-web; tail -20 $(RUN)/web.log; exit 1; \
	fi

stop: ## Stop the server started by `make start` (and its supervisor)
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

mcp: build ## Run the MCP server: HTTP on 127.0.0.1:8787/mcp, PQ channel on 127.0.0.1:8788
	cargo run -q -p pq-mcp -- serve

cli: build ## Chat with a model that uses the MCP tools (XAI_API_KEY, ANTHROPIC_API_KEY, OPENAI_API_KEY or MUSE_API_KEY)
	@target/debug/pq-cli chat $(ARGS)

build: ## Build server, CLI and web backend
	cargo build --workspace

test: ## Run every test (unit + end to end against the real binaries)
	cargo test --workspace

check: ## Quality gates: fmt, clippy -D warnings, tests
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

serve: build ## Run the MCP server: HTTP on :8787 and the PQ channel on :8788
	cargo run -q -p pq-mcp -- serve

web-build: ## Build the Rust/WASM frontend (needs trunk and the wasm32 target)
	cd web/frontend && trunk build --release

web: build web-build ## Web UI at http://127.0.0.1:8080 (starts its own MCP server)
	cargo run -q -p pq-web

web-autotest: build web-build ## Drive the real page in headless Chrome and print its report
	@./web/autotest.sh "$(CHROME)"

clean: ## Remove build output
	cargo clean
	cd web/frontend && cargo clean

assets: ## Regenerate the page's images with xAI (needs XAI_API_KEY; prompts are saved next to each image)
	web/gen-assets.sh
