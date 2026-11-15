.PHONY: fmt check check-modules docs-check shell-fmt shell-check swift-fmt swift-check swift-format-version \
	test test-short test-install view view-check view-test view-perf view-perf-baseline \
	desk desk-check desk-test desk-perf desk-perf-baseline \
	install dev-install local-app-install signing-setup workers server-perf server-perf-compare server-scale \
	macos-app macos-icon macos-test dictation-e2e

BINDIR ?= $(HOME)/.cargo/bin
APPDIR ?= $(HOME)/Applications
# installs discover the stable local identity in Keychain across checkouts.
# signing-setup creates it once per macOS user and pins it here for this checkout.
# an explicit SIGN_IDENTITY overrides discovery; '-' opts into ad-hoc signing.
-include .signing.local.mk
SIGN_IDENTITY ?=
CARGO_TARGET_DIR ?= target
# cargo config must not move the outputs that recipes and scripts read from here.
export CARGO_TARGET_DIR
# the viewer runs on macOS only; Linux is the server.
ifeq ($(shell uname -s),Darwin)
INSTALL_VIEW ?= local-app-install
endif
# include component unit tests; Cargo does not run dependency tests.
VIEW_CRATES := ev-view ev-view-ui ev-view-editor ev-view-document ev-view-terminal
VIEW_PACKAGES := $(addprefix -p ,$(VIEW_CRATES))
VIEW_EXCLUDES := $(addprefix --exclude ,$(VIEW_CRATES))
# release rebuilds the viewer in about 30s; dist trades minutes per build
# for slightly faster frames, so packaging opts into it, for ev as well.
VIEW_PROFILE ?= release
VIEW_BIN = $(CARGO_TARGET_DIR)/$(if $(filter dev test,$(VIEW_PROFILE)),debug,$(VIEW_PROFILE))/ev-view

# optimized local installs with debug info; share the existing release cache.
dev-install:
	CARGO_PROFILE_RELEASE_DEBUG=1 CARGO_INCREMENTAL=0 $(MAKE) install

# native install needs no cross toolchain; portable workers are explicit.
install:
	scripts/install.sh
	$(if $(INSTALL_VIEW),$(MAKE) $(INSTALL_VIEW))

# creating a signing identity changes your login Keychain and user code-signing
# trust. Normal builds and installs never create or replace certificates.
signing-setup:
	packaging/macos/signing.sh setup

workers:
	scripts/build-workers.sh

fmt:
	cargo fmt --all

SHELL_SCRIPTS := $(wildcard scripts/*.sh scripts/workers/*.sh packaging/macos/*.sh) packaging/macos/ev-launch crates/ev-tools/tests/support/linux-live.sh \
	crates/ev-dictation/tests/support/e2e.sh

shell-fmt:
	shfmt -i 4 -w $(SHELL_SCRIPTS)

shell-check:
	shfmt -i 4 -d $(SHELL_SCRIPTS)

SWIFTFORMAT ?= swiftformat
SWIFTFORMAT_VERSION := 0.64.4
COMPUTER_SWIFT := crates/ev-computer/assets crates/ev-computer/tests/support crates/ev-tools/tests/support/desktop.swift crates/ev-tools/tests/support/strand.swift \
	crates/ev-dictation/tests/support/keys.swift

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

view:
	cargo build --profile $(VIEW_PROFILE) -p ev-view

local-app-install: export SIGN_IDENTITY := $(SIGN_IDENTITY)
local-app-install: export BINDIR := $(if $(filter environment,$(origin BINDIR)),$(value BINDIR),$(BINDIR))
local-app-install: export APPDIR := $(if $(filter environment,$(origin APPDIR)),$(value APPDIR),$(APPDIR))
local-app-install: export VIEW_BIN := $(VIEW_BIN)
local-app-install: view
	packaging/macos/install.sh

view-check:
	cargo fmt --all --check
	cargo clippy $(VIEW_PACKAGES) --all-targets --all-features -- -D warnings

view-test:
	cargo test $(VIEW_PACKAGES)

# frame measurements need a quiet macOS GUI session. Preserve the baseline unless
# an intentional change to expected performance is explained with measurements.
view-perf:
	cargo build --release -p ev-view --features perf
	"$(CARGO_TARGET_DIR)/release/ev-view" perf

view-perf-baseline:
	cargo build --release -p ev-view --features perf
	"$(CARGO_TARGET_DIR)/release/ev-view" perf --write-baseline

# ev-desk replaces the viewer crates; see docs/ev-desk/README.md.
DESK_CRATES := ev-desk ev-ui ev-live ev-host ev-draw ev-gauge ev-edit ev-fonts ev-raster
DESK_PACKAGES := $(addprefix -p ,$(DESK_CRATES))

desk:
	cargo build --release -p ev-desk

desk-check:
	cargo fmt --check $(DESK_PACKAGES)
	cargo clippy $(DESK_PACKAGES) --all-targets --all-features -- -D warnings

desk-test:
	cargo test $(DESK_PACKAGES)

desk-perf:
	cargo build --release -p ev-desk --features perf
	"$(CARGO_TARGET_DIR)/release/ev-desk" perf

desk-perf-baseline:
	cargo build --release -p ev-desk --features perf
	"$(CARGO_TARGET_DIR)/release/ev-desk" perf --write-baseline

# server hot paths on generated journals: append, load, stream open, live
# fan-out, and listing. Compare runs on the same machine and profile.
# journals go under EV_PERF_DIR, by default in the target directory: the
# system temporary directory may be tmpfs, where fsync costs nothing.
server-perf server-scale: export EV_PERF_DIR ?= $(abspath $(CARGO_TARGET_DIR))/perf-scratch
server-perf:
	cargo test --release -p ev-session -p ev-server --features ev-session/perf,ev-server/perf --lib -- --ignored --nocapture --test-threads=1 bench_server_ --skip bench_server_scale

# server-perf of BASE (default main) against the working tree: builds both in
# release mode (a second target directory of several GB under
# $(CARGO_TARGET_DIR)/perf-compare) and runs ROUNDS rounds (default 3), minutes
# each. Reports slower, warn, noisy, and faster rows, changed allocation
# counts, and sync, system call, and context switch counts from one extra run
# when both sides report them. A noisy row is one whose median rose but whose
# minimum did not: rerun it before trusting either reading. A case only one
# side has, such as a new one, is listed with its counts. Other settings:
# CASE, CPUS, LOAD, WAIT, WARN, REGRESS, ALL.
server-perf-compare:
	python3 -B scripts/perf_compare.py

# many loaded sessions and concurrent subagent turns in one Manager; slower
# (about 2 minutes) and disk bound, so separate from server-perf.
server-scale:
	cargo test --release -p ev-session --features perf --lib -- --ignored --nocapture --test-threads=1 bench_server_scale

macos-app: VIEW_PROFILE = dist
# the bundle script installs ev through its own make.
macos-app: export CLI_PROFILE = dist
macos-app: export SIGN_IDENTITY := $(SIGN_IDENTITY)
macos-app: view
	VIEW_BIN="$(VIEW_BIN)" packaging/macos/bundle.sh

macos-icon:
	packaging/macos/render-icon.sh

macos-test:
	packaging/macos/test.sh

# drives TextEdit and ev-view on this desktop, so it needs Accessibility, a
# network and a codex login; read tests/support/e2e.sh before running it.
dictation-e2e: view
	crates/ev-dictation/tests/support/e2e.sh "$(VIEW_BIN)"
