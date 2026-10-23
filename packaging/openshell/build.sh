#!/bin/sh
# build only the binary and Dockerfile into the image context.
set -eu
cd "$(dirname "$0")/../.."
image=${1:-ev-openshell:local}
arch=${GOARCH:-$(go env GOARCH)}
mkdir -p .agi.local
context=$(mktemp -d "$PWD/.agi.local/openshell-image.XXXXXX")
trap 'rm -rf "$context"' EXIT HUP INT TERM
version=$(git describe --always --dirty)
CGO_ENABLED=0 GOOS=linux GOARCH="$arch" go build -trimpath \
    -ldflags "-X main.version=$version" -o "$context/ev" ./cmd/ev
CGO_ENABLED=0 GOOS=linux GOARCH="$arch" go build -trimpath \
    -o "$context/ev-openshell-check" ./packaging/openshell/check
cp packaging/openshell/Dockerfile "$context/Dockerfile"
cp packaging/openshell/start.sh "$context/start.sh"
docker build --platform "linux/$arch" -t "$image" "$context"
