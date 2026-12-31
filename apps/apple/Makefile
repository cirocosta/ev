# The local package consumed by both Apple clients. Keep the Swift 6.0 style
# and lint rules of EvKit while running from its neutral location.
SWIFTFORMAT ?= swiftformat
SWIFTLINT ?= swiftlint
# SwiftLint receives explicit files so the iOS config's included paths do
# not silently select the wrong tree. Require both source roots.
ifneq ($(words $(wildcard EvKit/Sources EvKit/Tests)),2)
$(error missing EvKit source or test directory)
endif
SOURCES := $(shell find EvKit/Sources -name '*.swift')
TESTS := $(shell find EvKit/Tests -name '*.swift')
ifeq ($(strip $(SOURCES)),)
$(error no EvKit Swift source files found)
endif
ifeq ($(strip $(TESTS)),)
$(error no EvKit Swift test files found)
endif

.PHONY: fmt lint test
fmt:
	"$(SWIFTFORMAT)" EvKit/Package.swift EvKit/Sources EvKit/Tests --config ../ios/.swiftformat --cache ignore
	"$(SWIFTLINT)" lint --fix --quiet --config ../ios/.swiftlint.yml $(SOURCES) $(TESTS)

lint:
	"$(SWIFTFORMAT)" EvKit/Package.swift EvKit/Sources EvKit/Tests --config ../ios/.swiftformat --cache ignore --lint
	"$(SWIFTLINT)" lint --strict --quiet --config ../ios/.swiftlint.yml $(SOURCES) $(TESTS)

test:
	swift test --package-path EvKit
