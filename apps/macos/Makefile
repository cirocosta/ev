CONFIGURATION ?= release
SWIFTFORMAT ?= swiftformat
APP := build/ev Assistant.app

.PHONY: app run test lint
app:
	swift build -c $(CONFIGURATION) --product EvAssistant
	mkdir -p "$(APP)/Contents/MacOS" "$(APP)/Contents/Resources"
	install -m 0644 Resources/Info.plist "$(APP)/Contents/Info.plist"
	install -m 0644 ../../packaging/macos/ev.icns "$(APP)/Contents/Resources/"
	install -m 0755 "$$(swift build -c $(CONFIGURATION) --show-bin-path)/EvAssistant" "$(APP)/Contents/MacOS/"
	codesign --force --sign - "$(APP)"

run: app
	open -n --env "EV_STATE=$${EV_STATE:-}" "$(APP)"

test:
	swift test

lint:
	"$(SWIFTFORMAT)" . --config .swiftformat --cache ignore --lint
	swiftlint lint --strict --quiet --config ../ios/.swiftlint.yml $(shell find Sources Tests -name '*.swift')
