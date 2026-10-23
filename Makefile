.PHONY: build install validate validate-install validate-skip view-skip test test-short check check-modules api api-check api-validate fmt view view-run view-install view-check view-test view-perf view-perf-baseline macos-app macos-icon macos-test

VERSION := $(shell git describe --always --dirty 2>/dev/null || echo dev)
GOFLAGS := -trimpath -ldflags "-X main.version=$(VERSION)"
GO_MODULE_DIRS := . sdk/go cli

build: validate
	go build $(GOFLAGS) -o bin/ev ./cmd/ev
	install -m 0755 "$(VALIDATE_BIN)" bin/ev-validate

# install also builds and installs ev-view on macOS (view-install, the
# dist profile). elsewhere it skips the viewer, but can install the helper.
# set INSTALL_VIEW= to skip the viewer, or INSTALL_VIEW=view-install to
# build it anyway.
INSTALL_VIEW ?= $(if $(filter Darwin,$(shell uname -s)),$(if $(shell command -v cargo),view-install,view-skip))

# validation is headless on both macOS and Linux; Rust is optional for Go-only
# installations, which report validation unavailable rather than blame diagrams.
INSTALL_VALIDATE ?= $(if $(shell command -v cargo),validate-install,validate-skip)

install: $(INSTALL_VIEW) $(INSTALL_VALIDATE)
	GOOS="$$(go env GOHOSTOS)" GOARCH="$$(go env GOHOSTARCH)" go run ./cmd/ev-install -version "$(VERSION)"

validate:
	cd view && cargo build --release -p ev-validate

validate-install: validate
	@bin="$$(go env GOBIN)"; bin="$${bin:-$$(go env GOPATH)/bin}"; \
	install -d "$$bin" && install -m 0755 "$(VALIDATE_BIN)" "$$bin/ev-validate"

validate-skip:
	@echo "skipping ev-validate: install Rust and run make validate-install to enable automatic diagram repair"

view-skip:
	@echo "skipping ev-view: cargo is not on PATH; install Rust (CONTRIBUTING.md), then run make view-install"

test:
	@set -e; for module in $(GO_MODULE_DIRS); do \
		(cd "$$module" && GOWORK=off go test -race ./...); \
	done

# test-short skips tests that take a second or more; run test before merging.
test-short:
	@set -e; for module in $(GO_MODULE_DIRS); do \
		(cd "$$module" && GOWORK=off go test -race -short ./...); \
	done

check: check-modules api-check api-validate
	@set -e; for module in $(GO_MODULE_DIRS); do \
		(cd "$$module" && GOWORK=off go vet ./... && \
		 GOWORK=off golangci-lint run --config "$(CURDIR)/.golangci.yml" ./...); \
	done

check-modules:
	GOWORK=off go run ./scripts/check-modules.go

api:
	GOWORK=off go run ./cmd/ev-api

api-check:
	GOWORK=off go run ./cmd/ev-api -check

api-validate:
	uv run api/validate.py

fmt:
	@set -e; for module in $(GO_MODULE_DIRS); do \
		(cd "$$module" && GOWORK=off golangci-lint fmt --config "$(CURDIR)/.golangci.yml" ./...); \
	done

# ev-view, the native session viewer in view/ (rust). cargo runs in
# view/, so a relative CARGO_TARGET_DIR is relative to it.
VIEW_TARGET := $(if $(CARGO_TARGET_DIR),$(if $(filter /%,$(CARGO_TARGET_DIR)),,view/)$(CARGO_TARGET_DIR),view/target)
VIEW_BIN := $(VIEW_TARGET)/dist/ev-view
VALIDATE_BIN := $(VIEW_TARGET)/release/ev-validate

view:
	cd view && cargo build --profile dist -p ev-view

view-run:
	cd view && cargo run --release -p ev-view

# install ev-view beside ev, where `ev view` looks for it.
view-install: view
	@bin="$$(go env GOBIN)"; bin="$${bin:-$$(go env GOPATH)/bin}"; \
	install -d "$$bin" && install -m 0755 "$(VIEW_BIN)" "$$bin/ev-view" && \
	echo "installed $$bin/ev-view"

view-check:
	cd view && cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings

view-test:
	cd view && cargo test

# ev-mermaid uses only the parser/layout crate, not the native viewer.
.PHONY: mermaid mermaid-install
mermaid:
	cd view && cargo build --release -p ev-mermaid --bin ev-mermaid

mermaid-install: mermaid
	@bin="$$(go env GOBIN)"; bin="$${bin:-$$(go env GOPATH)/bin}"; \
	install -d "$$bin" && install -m 0755 "$(VIEW_TARGET)/release/ev-mermaid" "$$bin/ev-mermaid" && \
	echo "installed $$bin/ev-mermaid"

# view-perf times the viewer in release (model work per event, and frames
# of real views drawn in a hidden window) and counts allocations per
# sample, compares each case with view/perf-baseline.json, prints a
# table, and fails when a case's p95 is 30% slower than the baseline or
# over its budget, or when it allocates more than 1% more or retires
# more than 10% more instructions. each run is kept in
# ~/.local/state/ev-view/perf-history.jsonl (ev-view perf --history).
# the perf feature installs the counting allocator; other builds keep
# the system's. run it after every change under view/ and paste the
# table into the pr.
view-perf:
	cd view && cargo build --release -p ev-view --features perf
	"$(VIEW_TARGET)/release/ev-view" perf

# view-perf-baseline rewrites view/perf-baseline.json from this machine;
# commit it with the reason the numbers changed.
view-perf-baseline:
	cd view && cargo build --release -p ev-view --features perf
	"$(VIEW_TARGET)/release/ev-view" perf --write-baseline

# local ad-hoc signed packaging; no publication or notarization.
MACOS_VERSION ?= 0.1.0
MACOS_BUILD ?= 1
macos-app: view
	MACOS_VERSION="$(MACOS_VERSION)" MACOS_BUILD="$(MACOS_BUILD)" VIEW_BIN="$(VIEW_BIN)" packaging/macos/bundle.sh

macos-icon:
	packaging/macos/render-icon.sh

macos-test:
	packaging/macos/test.sh
