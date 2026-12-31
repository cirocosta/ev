# The local package consumed by both Apple clients. Keep the Swift 6.0 style
# and lint rules of EvKit while running from its neutral location.
SWIFTFORMAT ?= swiftformat
SWIFTLINT ?= swiftlint
SOURCES := $(shell find EvKit/Sources EvKit/Tests -name '*.swift')

.PHONY: fmt lint test
fmt:
	"$(SWIFTFORMAT)" EvKit/Sources EvKit/Tests --config ../ios/.swiftformat --cache ignore
	"$(SWIFTLINT)" lint --fix --quiet --config ../ios/.swiftlint.yml $(SOURCES)

lint:
	"$(SWIFTFORMAT)" EvKit/Sources EvKit/Tests --config ../ios/.swiftformat --cache ignore --lint
	"$(SWIFTLINT)" lint --strict --quiet --config ../ios/.swiftlint.yml $(SOURCES)

test:
	swift test --package-path EvKit
