.PHONY: build install test test-short check fmt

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
