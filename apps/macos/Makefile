CONFIGURATION ?= release
SWIFTFORMAT ?= swiftformat
APP := build/ev Assistant.app

.PHONY: app run test lint
app:
	swift build -c $(CONFIGURATION) --product EvAssistant
	mkdir -p "$(APP)/Contents/MacOS" "$(APP)/Contents/Resources"
	install -m 0644 Resources/Info.plist "$(APP)/Contents/Info.plist"
	xcrun actool "$(CURDIR)/Resources/AppIcon.icon" --compile "$(CURDIR)/$(APP)/Contents/Resources" \
		--app-icon AppIcon --platform macosx --target-device mac --minimum-deployment-target 26.0 \
		--output-partial-info-plist "$(CURDIR)/build/AppIcon.plist" --output-format human-readable-text
	/usr/libexec/PlistBuddy -c "Merge build/AppIcon.plist" "$(APP)/Contents/Info.plist"
	install -m 0755 "$$(swift build -c $(CONFIGURATION) --show-bin-path)/EvAssistant" "$(APP)/Contents/MacOS/"
	codesign --force --sign - "$(APP)"

run: app
	open -n --env "EV_STATE=$${EV_STATE:-}" "$(APP)"

test:
	swift test

lint:
	"$(SWIFTFORMAT)" . --config .swiftformat --cache ignore --lint
	swiftlint lint --strict --quiet --config ../ios/.swiftlint.yml $(shell find Sources Tests -name '*.swift')
