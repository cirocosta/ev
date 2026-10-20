//go:build darwin && (arm64 || amd64)

package audio

// OpenCapture opens only the default microphone, converted to 24 kHz mono
// PCM16 by AudioToolbox. It never creates or starts an output queue.
func OpenCapture() (Capture, error) {
	api, err := loadQueueAPI()
	if err != nil {
		return nil, err
	}
	c := newCapture()
	err = c.openNative(
		func(kind nativeDeviceKind, callback nativeDataProc) (nativeDesktopDevice, error) {
			return newQueueDevice(api, kind, callback, c.failure)
		},
	)
	if err != nil {
		return nil, err
	}
	return c, nil
}
