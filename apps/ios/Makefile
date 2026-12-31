# the ios client: format, lint, test, and build. see ../../docs/ios.md.
SIMULATOR ?= iPhone 18 Pro
DESTINATION = platform=iOS Simulator,name=$(SIMULATOR)

.PHONY: hang-report mac fmt lint check test test-app project build

fmt:
	$(MAKE) -C ../apple fmt
	swiftformat . --cache ignore
	swiftlint lint --fix --quiet

lint:
	$(MAKE) -C ../apple lint
	swiftformat . --cache ignore --lint
	swiftlint lint --strict --quiet

test:
	$(MAKE) -C ../apple test

# model tests in the app, without a server; the ui tests need one.
test-app: project
	xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile -destination '$(DESTINATION)' -only-testing:EvMobileTests

# the notes of a run with EV_HANG set; DEVICE=<udid> for a phone.
hang-report:
	./hang-report $(DEVICE)

# the same app in a window on this mac (mac catalyst).
mac:
	./mac

project:
	xcodegen generate

build: project
	xcodebuild -project EvMobile.xcodeproj -scheme EvMobile -destination '$(DESTINATION)' build

check: lint test test-app
