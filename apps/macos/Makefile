CONFIGURATION ?= release
APP := build/ev Assistant.app

.PHONY: app run test
app:
	swift build -c $(CONFIGURATION) --product EvAssistant
	mkdir -p "$(APP)/Contents/MacOS"
	install -m 0644 Resources/Info.plist "$(APP)/Contents/Info.plist"
	install -m 0755 "$$(swift build -c $(CONFIGURATION) --show-bin-path)/EvAssistant" "$(APP)/Contents/MacOS/"
	codesign --force --sign - "$(APP)"

run: app
	open "$(APP)"

test:
	swift test
