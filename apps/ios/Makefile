# the ios client: format, lint, test, and build. see README.md.
SIMULATOR ?= iPhone 18 Pro
DESTINATION = platform=iOS Simulator,name=$(SIMULATOR)

.PHONY: fmt lint check test project build

fmt:
	swiftformat . --cache ignore
	swiftlint lint --fix --quiet

lint:
	swiftformat . --cache ignore --lint
	swiftlint lint --strict --quiet

test:
	cd EvKit && swift test

project:
	xcodegen generate

build: project
	xcodebuild -project EvMobile.xcodeproj -scheme EvMobile -destination '$(DESTINATION)' build

check: lint test build
