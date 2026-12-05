# skimrow — build / test / package.
#
# Windows binaries are built ON Windows (MSVC + the Windows SDK) or by CI:
# gpui embeds its shaders and manifest only when built there. macOS must be
# built on a Mac (the `macos*` targets); `sqls` cross-builds to every arch via Go.
#
# Common: `make build` `make test` `make run` `make clippy` `make fmt`

CARGO ?= $(HOME)/.cargo/bin/cargo

.PHONY: all build run test clippy fmt fmt-check sqls dev-sqls \
        macos macos-arm macos-x64 package-macos clean help

all: build

## --- local dev ------------------------------------------------------------

build: ## Debug build of the app
	$(CARGO) build -p skimrow-app

run: build dev-sqls ## Build + run the app (dev)
	./target/debug/skimrow

test: ## Run all tests (Postgres ones need SKIMROW_TEST_*, see the README)
	$(CARGO) test --workspace

clippy: ## Lint every crate, warnings as errors (what CI runs)
	$(CARGO) clippy --workspace --all-targets -- -D warnings

fmt: ## Format every crate (rustfmt.toml)
	$(CARGO) fmt --all

fmt-check: ## Fail on unformatted code (what CI runs)
	$(CARGO) fmt --all --check

## --- sqls language server (Go, all arches) --------------------------------

sqls: ## Cross-build sqls for every arch into dist/sqls/
	bash scripts/build-sqls.sh

dev-sqls: dist/sqls/sqls-linux-arm64 ## Stage the dev sqls next to the debug exe
	@cp dist/sqls/sqls-linux-arm64 target/debug/sqls 2>/dev/null || true

dist/sqls/sqls-linux-arm64:
	bash scripts/build-sqls.sh

## --- macOS (must run ON a Mac; no SDK on the Linux dev box) ----------------

macos: macos-arm ## Alias: native macOS build (Apple Silicon)

macos-arm: ## Native release build for Apple Silicon (run on a Mac)
	$(CARGO) build -p skimrow-app --release --target aarch64-apple-darwin

macos-x64: ## Native release build for Intel macOS (run on a Mac)
	$(CARGO) build -p skimrow-app --release --target x86_64-apple-darwin

package-macos: sqls ## Assemble skimrow.app for the host arch + bundle sqls (run on a Mac)
	bash scripts/package-macos.sh

## -------------------------------------------------------------------------

clean: ## Remove build + dist artifacts
	$(CARGO) clean
	rm -rf dist

help: ## List targets
	@grep -E '^[a-zA-Z0-9_-]+:.*?## .*$$' $(MAKEFILE_LIST) \
	  | awk 'BEGIN{FS=":.*?## "}{printf "  \033[36m%-20s\033[0m %s\n", $$1, $$2}'
