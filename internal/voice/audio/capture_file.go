package audio

import "time"

// OpenCaptureFile feeds a WAV file of PCM16 mono at 24 kHz through the
// same input-only capture as the microphone, one frame every 20 ms, then
// silence until Stop. It never opens an audio device.
func OpenCaptureFile(path string) (Capture, error) {
	pcm, err := readWAV(path)
	if err != nil {
		return nil, err
	}
	c := newCapture()
	err = c.openNative(
		func(_ nativeDeviceKind, callback nativeDataProc) (nativeDesktopDevice, error) {
			return &fileSource{
				pcm:      pcm,
				callback: callback,
				stop:     make(chan struct{}),
				done:     make(chan struct{}),
			}, nil
		},
	)
	if err != nil {
		return nil, err
	}
	return c, nil
}

// fileSource stands in for the native capture device: Uninit joins its
// callbacks, as the native device does.
type fileSource struct {
	pcm      []byte
	callback nativeDataProc
	stop     chan struct{}
	done     chan struct{}
}

func (s *fileSource) Start() error {
	go s.feed()
	return nil
}

func (s *fileSource) feed() {
	defer close(s.done)
	ticker := time.NewTicker(20 * time.Millisecond)
	defer ticker.Stop()
	var frame [frameBytes]byte
	for offset := 0; ; offset += frameBytes {
		select {
		case <-s.stop:
			return
		case <-ticker.C:
		}
		clear(frame[:])
		if offset < len(s.pcm) {
			copy(frame[:], s.pcm[offset:])
		}
		s.callback(nil, frame[:], FrameSamples)
	}
}

func (s *fileSource) Uninit() error {
	close(s.stop)
	<-s.done
	return nil
}
