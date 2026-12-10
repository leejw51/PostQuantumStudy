.DEFAULT_GOAL := help
.PHONY: help build test check fmt demo crack selftest serve web web-build web-autotest clean

CHROME ?= /Applications/Google Chrome.app/Contents/MacOS/Google Chrome

help: ## Show this help
	@grep -E '^[a-zA-Z_-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  make %-14s %s\n", $$1, $$2}'

build: ## Build server, CLI and web backend
	cargo build --workspace

test: ## Run every test (unit + end to end against the real binaries)
	cargo test --workspace

check: ## Quality gates: fmt, clippy -D warnings, tests
	cargo fmt --all --check
	cd web/frontend && cargo fmt --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace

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
