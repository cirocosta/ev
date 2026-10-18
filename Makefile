.PHONY: build install test test-short check fmt view view-run view-install view-check view-test view-perf

VERSION := $(shell git describe --always --dirty 2>/dev/null || echo dev)
GOFLAGS := -trimpath -ldflags "-X main.version=$(VERSION)"

build:
	go build $(GOFLAGS) -o bin/ev ./cmd/ev

install:
	go install $(GOFLAGS) ./cmd/ev

test:
	go test -race ./...

# test-short skips tests that take a second or more; run test before merging.
test-short:
	go test -race -short ./...

check:
	go vet ./...
	golangci-lint run ./...

fmt:
	golangci-lint fmt ./...

# ev-view, the native session viewer in view/ (rust).
view:
	cd view && cargo build --release

view-run:
	cd view && cargo run --release

# install ev-view beside ev, where `ev view` looks for it.
view-install: view
	@bin="$$(go env GOBIN)"; bin="$${bin:-$$(go env GOPATH)/bin}"; \
	install -d "$$bin" && install -m 0755 view/target/release/ev-view "$$bin/ev-view" && \
	echo "installed $$bin/ev-view"

view-check:
	cd view && cargo fmt --check && cargo clippy --all-targets -- -D warnings

view-test:
	cd view && cargo test

# view-perf times what the view does per event on a long session, in
# release, and fails over budget; run it after changes to the timeline.
view-perf:
	cd view && cargo test --release -p ev-view perf -- --include-ignored --nocapture
