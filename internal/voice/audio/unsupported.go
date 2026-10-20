//go:build !darwin || (!arm64 && !amd64)

package audio

import "errors"

// OpenCapture does not initialize audio on unsupported platforms.
func OpenCapture() (Capture, error) {
	return nil, errors.New(
		"microphone dictation needs macOS on arm64 or amd64; run dictation on a supported Mac",
	)
}

// Open does not initialize audio on unsupported platforms.
func Open() (Device, error) {
	return nil, errors.New(
		"voice needs macOS on arm64 or amd64 for its microphone and speaker; " +
			"set EV_VOICE_INPUT to a WAV file to test without audio devices",
	)
}
