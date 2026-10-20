package audio

import (
	"errors"
	"sync"
	"sync/atomic"
)

const capturePackets = 512

const (
	captureFaultOverflow int32 = iota + 1
	captureFaultPCM
)

// Packet owns Size bytes of PCM16 little-endian audio. Unlike duplex Chunk,
// packets may contain any number of samples up to FrameSamples, including a
// final partial frame. Receiving a packet transfers its array by value.
type Packet struct {
	Data              [frameBytes]byte
	Size              int
	SampleRate        uint32
	NumChannels       uint16
	SamplesPerChannel uint32
}

// Capture is an input-only stream. Stop joins native callbacks and closes
// Captured before returning, without waiting for a consumer. All accepted
// packets remain available to drain after Stop. Stop is concurrent and
// idempotent. Failure closes on terminal failure only; Err is sticky.
// Immediate native stop may discard samples not yet delivered by the OS.
type Capture interface {
	Captured() <-chan Packet
	Stop() error
	Failure() <-chan struct{}
	Err() error
}

var (
	errCaptureOverflow = errors.New(
		"microphone capture queue overflow; retry dictation with a faster consumer",
	)
	errCapturePCM = errors.New("microphone returned incomplete PCM16 samples; retry dictation")
)

type capture struct {
	packets   chan Packet
	failure   *queueFailure
	fault     atomic.Int32
	stopped   atomic.Bool
	nativeErr atomic.Pointer[captureStopError]
	once      sync.Once
	device    nativeDesktopDevice
	stopErr   error
}

type captureStopError struct{ err error }

func newCapture() *capture {
	return &capture{packets: make(chan Packet, capturePackets), failure: newQueueFailure()}
}

func (c *capture) Captured() <-chan Packet  { return c.packets }
func (c *capture) Failure() <-chan struct{} { return c.failure.ready }
func (c *capture) Err() error {
	switch c.failure.signaled.Load() {
	case failureSourceCallback:
		return c.failure.err()
	case failureSourceCapture:
		if c.fault.Load() == captureFaultOverflow {
			return errCaptureOverflow
		}
		return errCapturePCM
	case failureSourceStop:
		return c.nativeErr.Load().err
	}
	return nil
}

func (c *capture) fail(code int32) {
	if c.fault.CompareAndSwap(0, code) {
		c.failure.signalSource(failureSourceCapture)
	}
}

func (c *capture) callback(_ []byte, in []byte, _ uint32) {
	if c.stopped.Load() || c.fault.Load() != 0 || c.failure.queue.Load() != nil {
		return
	}
	if len(in)&1 != 0 {
		c.fail(captureFaultPCM)
		return
	}
	for len(in) > 0 {
		p := Packet{Size: min(len(in), frameBytes), SampleRate: SampleRate, NumChannels: Channels}
		p.SamplesPerChannel = uint32(p.Size / 2)
		copy(p.Data[:], in[:p.Size])
		select {
		case c.packets <- p:
			in = in[p.Size:]
		default:
			c.fail(captureFaultOverflow)
			return
		}
	}
}

func (c *capture) Stop() error {
	c.once.Do(func() {
		// keep accepting callbacks delivered during synchronous native shutdown.
		if c.device != nil {
			c.stopErr = c.device.Uninit()
		}
		c.stopped.Store(true)
		if c.stopErr != nil {
			c.nativeErr.Store(&captureStopError{c.stopErr})
			c.failure.signalSource(failureSourceStop)
		}
		close(c.packets)
		c.stopErr = errors.Join(c.stopErr, c.Err())
	})
	return c.stopErr
}

func (c *capture) openNative(
	init func(nativeDeviceKind, nativeDataProc) (nativeDesktopDevice, error),
) error {
	var err error
	c.device, err = init(nativeCapture, c.callback)
	if err == nil {
		err = c.device.Start()
	}
	if err != nil {
		return errors.Join(err, c.Stop())
	}
	return nil
}
