.PHONY: workers build install dev-install test test-short test-install check check-modules docs-check fmt validate validate-install view view-run view-install view-check view-test view-perf view-perf-baseline server-perf server-scale mermaid mermaid-install macos-app macos-icon macos-test

INSTALL_WORKERS ?=
BINDIR ?= $(HOME)/.cargo/bin
APPDIR ?= $(HOME)/Applications
CARGO_TARGET_DIR ?= target
# the viewer runs on macOS only; Linux is the server.
ifeq ($(shell uname -s),Darwin)
INSTALL_VIEW ?= local-app-install
else
INSTALL_VIEW ?=
endif
INSTALL_VALIDATE ?=
# include component unit tests; Cargo does not run dependency tests.
VIEW_PACKAGES := -p ev-view -p ev-view-ui -p ev-view-editor -p ev-view-document
VIEW_EXCLUDES := --exclude ev-view --exclude ev-view-ui --exclude ev-view-editor --exclude ev-view-document
# release rebuilds the viewer in about 30s; dist trades minutes per build
# for slightly faster frames, so packaging opts into it, for ev as well.
VIEW_PROFILE ?= release
CLI_PROFILE ?= release
VIEW_BIN = $(CARGO_TARGET_DIR)/$(if $(filter dev test,$(VIEW_PROFILE)),debug,$(VIEW_PROFILE))/ev-view
VALIDATE_BIN := $(CARGO_TARGET_DIR)/release/ev-validate

# the GUI is optional; the CLI and validation service build on a headless host.
build:
	cargo build --release -p ev-cli -p ev-validate
	install -d bin
	install -m 0755 "$(CARGO_TARGET_DIR)/release/ev" bin/ev
	install -m 0755 "$(VALIDATE_BIN)" bin/ev-validate

# optimized local installs with debug info; share the existing release cache.
dev-install:
	CARGO_PROFILE_RELEASE_DEBUG=1 CARGO_INCREMENTAL=0 $(MAKE) install CLI_PROFILE=release VIEW_PROFILE=release

# native install needs no cross toolchain; portable workers are explicit.
install:
	WORKER_ARTIFACTS="$(WORKER_ARTIFACTS)" INSTALL_WORKERS="$(INSTALL_WORKERS)" scripts/install.sh --check
ifneq ($(strip $(filter-out local-app-install,$(INSTALL_VIEW)) $(INSTALL_VALIDATE)),)
	$(MAKE) $(filter-out local-app-install,$(INSTALL_VIEW)) $(INSTALL_VALIDATE)
endif
	BINDIR="$(BINDIR)" CARGO_TARGET_DIR="$(CARGO_TARGET_DIR)" CLI_PROFILE="$(CLI_PROFILE)" WORKER_ARTIFACTS="$(WORKER_ARTIFACTS)" INSTALL_WORKERS="$(INSTALL_WORKERS)" scripts/install.sh
ifneq ($(filter local-app-install,$(INSTALL_VIEW)),)
	$(MAKE) local-app-install
endif

workers:
	scripts/build-workers.sh

fmt:
	cargo fmt --all

SHFMT ?= shfmt
SHELL_SCRIPTS := $(wildcard scripts/*.sh scripts/workers/*.sh packaging/macos/*.sh) packaging/macos/ev-launch

.PHONY: shell-fmt shell-check
shell-fmt:
	"$(SHFMT)" -i 4 -w $(SHELL_SCRIPTS)

shell-check:
	"$(SHFMT)" -i 4 -d $(SHELL_SCRIPTS)

SWIFTFORMAT ?= swiftformat
SWIFTFORMAT_VERSION := 0.64.4
COMPUTER_SWIFT := crates/ev-computer/assets crates/ev-computer/tests/support crates/ev-tools/tests/support/desktop.swift

.PHONY: swift-fmt swift-check swift-format-version
swift-format-version:
	@test "$$("$(SWIFTFORMAT)" --version)" = "$(SWIFTFORMAT_VERSION)" || { \
		echo "use SwiftFormat $(SWIFTFORMAT_VERSION); set SWIFTFORMAT to its executable" >&2; exit 1; }

swift-fmt: swift-format-version
	"$(SWIFTFORMAT)" $(COMPUTER_SWIFT) --config .swiftformat --cache ignore

swift-check: swift-format-version
	"$(SWIFTFORMAT)" $(COMPUTER_SWIFT) --config .swiftformat --cache ignore --lint

check: check-modules
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --all-features -- -D warnings

check-modules:
	sh scripts/test-check-crates.sh
	scripts/check-crates.sh

docs-check:
	uv run --with markdown-it-py==4.0.0 python -B -m unittest discover -s scripts -p test_check_docs.py
	uv run --with markdown-it-py==4.0.0 python -B scripts/check_docs.py

# deterministic tests use fake providers and scratch paths. Live integrations opt in.
test: test-install
	cargo test --workspace

test-short: test-install
	cargo test --workspace $(VIEW_EXCLUDES)

test-install:
	sh scripts/test-install.sh
	sh scripts/test-local-app-install.sh

validate:
	cargo build --release -p ev-validate

validate-install: validate
	install -d "$(BINDIR)"
	install -m 0755 "$(VALIDATE_BIN)" "$(BINDIR)/ev-validate"

view:
	cargo build --profile $(VIEW_PROFILE) -p ev-view

view-run:
	cargo run --release -p ev-view

.PHONY: local-app-install
local-app-install: export BINDIR := $(if $(filter environment,$(origin BINDIR)),$(value BINDIR),$(BINDIR))
local-app-install: export APPDIR := $(if $(filter environment,$(origin APPDIR)),$(value APPDIR),$(APPDIR))
local-app-install: export VIEW_BIN := $(VIEW_BIN)
local-app-install: view
	packaging/macos/install.sh

view-install: view
	install -d "$(BINDIR)"
	@set -eu; \
	stage=$$(mktemp "$(BINDIR)/.ev-view-install.XXXXXX"); \
	trap 'rm -f "$$stage"' EXIT; \
	trap 'exit 129' HUP; \
	trap 'exit 130' INT; \
	trap 'exit 143' TERM; \
	install -m 0755 "$(VIEW_BIN)" "$$stage"; \
	mv -f "$$stage" "$(BINDIR)/ev-view"

view-check:
	cargo fmt --all --check
	cargo clippy $(VIEW_PACKAGES) --all-targets --all-features -- -D warnings

view-test:
	cargo test $(VIEW_PACKAGES)

mermaid:
	cargo build --release -p ev-mermaid --bin ev-mermaid

mermaid-install: mermaid
	install -d "$(BINDIR)"
	install -m 0755 "$(CARGO_TARGET_DIR)/release/ev-mermaid" "$(BINDIR)/ev-mermaid"

# frame measurements need a quiet macOS GUI session. Preserve the baseline unless
# an intentional change to expected performance is explained with measurements.
view-perf:
	cargo build --release -p ev-view --features perf
	"$(CARGO_TARGET_DIR)/release/ev-view" perf

view-perf-baseline:
	cargo build --release -p ev-view --features perf
	"$(CARGO_TARGET_DIR)/release/ev-view" perf --write-baseline

# server hot paths on generated journals: append, load, stream open, live
# fan-out, and listing. Compare runs on the same machine and profile.
# journals go under EV_PERF_DIR, by default in the target directory: the
# system temporary directory may be tmpfs, where fsync costs nothing.
PERF_DIR ?= $(abspath $(CARGO_TARGET_DIR))/perf-scratch
server-perf server-scale: export EV_PERF_DIR ?= $(PERF_DIR)
server-perf:
	cargo test --release -p ev-session -p ev-server --features ev-session/perf,ev-server/perf --lib -- --ignored --nocapture --test-threads=1 bench_server_ --skip bench_server_scale

# many loaded sessions and concurrent subagent turns in one Manager; slower
# (about 2 minutes) and disk bound, so separate from server-perf.
server-scale:
	cargo test --release -p ev-session --features perf --lib -- --ignored --nocapture --test-threads=1 bench_server_scale

MACOS_VERSION ?= 0.1.0
MACOS_BUILD ?= 1
macos-app: VIEW_PROFILE = dist
# the bundle script installs ev through its own make.
macos-app: export CLI_PROFILE = dist
macos-app: view
	MACOS_VERSION="$(MACOS_VERSION)" MACOS_BUILD="$(MACOS_BUILD)" VIEW_BIN="$(VIEW_BIN)" WORKER_ARTIFACTS="$(WORKER_ARTIFACTS)" packaging/macos/bundle.sh

macos-icon:
	packaging/macos/render-icon.sh

macos-test:
	packaging/macos/test.sh
