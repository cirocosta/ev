package audio

import (
	"errors"
	"sync"
	"testing"
)

type captureNativeStub struct{ stop func() error }

func (s captureNativeStub) Start() error  { return nil }
func (s captureNativeStub) Uninit() error { return s.stop() }

func TestStrictCaptureDrainPartialAndConcurrentStop(t *testing.T) {
	c := newCapture()
	c.callback(nil, []byte{1, 2, 3, 4, 5, 6}, 3)
	c.device = captureNativeStub{stop: func() error {
		c.callback(nil, []byte{7, 8}, 1)
		return nil
	}}
	var wg sync.WaitGroup
	for range 12 {
		wg.Go(func() {
			if err := c.Stop(); err != nil {
				t.Error(err)
			}
		})
	}
	wg.Wait()
	var got []byte
	for p := range c.Captured() {
		if p.SampleRate != SampleRate || p.NumChannels != Channels ||
			int(p.SamplesPerChannel)*2 != p.Size {
			t.Fatalf("invalid packet: %+v", p)
		}
		got = append(got, p.Data[:p.Size]...)
	}
	if string(got) != string([]byte{1, 2, 3, 4, 5, 6, 7, 8}) {
		t.Fatalf("lost samples: %v", got)
	}
}

func TestStrictCaptureOverflowIsSticky(t *testing.T) {
	c := newCapture()
	for range capturePackets {
		c.callback(nil, []byte{1, 2}, 1)
	}
	c.callback(nil, []byte{3, 4}, 1)
	select {
	case <-c.Failure():
	default:
		t.Fatal("overflow did not signal failure")
	}
	first := c.Err()
	if first == nil {
		t.Fatal("missing error")
	}
	<-c.Captured()
	c.callback(nil, []byte{5, 6}, 1)
	if err := c.Stop(); !errors.Is(err, first) {
		t.Fatalf("stop: %v", err)
	}
	n := 0
	for range c.Captured() {
		n++
	}
	if n != capturePackets-1 {
		t.Fatalf("accepted input after failure: %d", n)
	}
}

func TestStrictCaptureStopError(t *testing.T) {
	c := newCapture()
	want := errors.New("native stop")
	c.device = captureNativeStub{stop: func() error { return want }}
	if !errors.Is(c.Stop(), want) || !errors.Is(c.Err(), want) {
		t.Fatal("native error lost")
	}
	select {
	case <-c.Failure():
	default:
		t.Fatal("native stop failure not signaled")
	}
}

func TestStrictCaptureCallbackAllocations(t *testing.T) {
	c := newCapture()
	pcm := make([]byte, frameBytes+6)
	if n := testing.AllocsPerRun(100, func() {
		c.callback(nil, pcm, uint32(len(pcm)/2))
		<-c.Captured()
		<-c.Captured()
	}); n != 0 {
		t.Fatalf("callback allocations: %v", n)
	}
	_ = c.Stop()
}

func TestStrictCaptureInputOnlyAndNativeErrors(t *testing.T) {
	for _, failure := range []string{"", "create", "allocate0", "start", "stop", "dispose"} {
		t.Run(failure, func(t *testing.T) {
			f := newFakeQueue(failure)
			f.api.newOutput = nil // opening output would panic.
			c := newCapture()
			err := c.openNative(
				func(kind nativeDeviceKind, callback nativeDataProc) (nativeDesktopDevice, error) {
					if kind != nativeCapture {
						t.Fatal("opened output")
					}
					return newQueueDevice(&f.api, kind, callback, c.failure)
				},
			)
			if failure == "create" || failure == "allocate0" || failure == "start" {
				if err == nil {
					t.Fatal("startup failure lost")
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			b := f.buffers[0]
			b.Size = 6
			copy(f.data[0], []byte{1, 2, 3, 4, 5, 6})
			queueInputCallback(f.slot, f.handle, b, nil, 3, nil)
			err = c.Stop()
			if (err != nil) != (failure != "") {
				t.Fatalf("stop: %v", err)
			}
			p, ok := <-c.Captured()
			if !ok || p.Size != 6 || p.Data[5] != 6 {
				t.Fatalf("partial lost: %+v", p)
			}
			if _, ok := <-c.Captured(); ok {
				t.Fatal("source not closed")
			}
		})
	}
}

func TestStrictCaptureNativeCallbackFailure(t *testing.T) {
	f := newFakeQueue("")
	c := newCapture()
	if err := c.openNative(
		func(kind nativeDeviceKind, callback nativeDataProc) (nativeDesktopDevice, error) {
			return newQueueDevice(&f.api, kind, callback, c.failure)
		},
	); err != nil {
		t.Fatal(err)
	}
	f.buffers[0].Size = 3
	queueInputCallback(f.slot, f.handle, f.buffers[0], nil, 0, nil)
	select {
	case <-c.Failure():
	default:
		t.Fatal("missing callback failure")
	}
	if c.Err() == nil || c.Stop() == nil {
		t.Fatal("callback failure lost")
	}
}

func TestStrictCaptureStopJoinsCallback(t *testing.T) {
	c := newCapture()
	entered, release, done := make(chan struct{}), make(chan struct{}), make(chan struct{})
	c.device = captureNativeStub{stop: func() error {
		close(entered)
		<-release
		c.callback(nil, []byte{9, 10}, 1)
		return nil
	}}
	go func() { _ = c.Stop(); close(done) }()
	<-entered
	select {
	case <-done:
		t.Fatal("stop returned before native join")
	default:
	}
	close(release)
	<-done
	p, ok := <-c.Captured()
	if !ok || p.Size != 2 || p.Data[0] != 9 {
		t.Fatal("joined callback lost")
	}
	if _, ok := <-c.Captured(); ok {
		t.Fatal("capture not closed")
	}
}

func TestStrictCaptureSplitsAndOwnsPCM(t *testing.T) {
	c := newCapture()
	pcm := make([]byte, frameBytes+6)
	for i := range pcm {
		pcm[i] = byte(i)
	}
	c.callback(nil, pcm, uint32(len(pcm)/2))
	clear(pcm)
	if err := c.Stop(); err != nil {
		t.Fatal(err)
	}
	n := 0
	for p := range c.Captured() {
		for _, b := range p.Data[:p.Size] {
			if b != byte(n) {
				t.Fatalf("sample byte %d changed: %d", n, b)
			}
			n++
		}
	}
	if n != frameBytes+6 {
		t.Fatalf("lost partial: %d", n)
	}
}

func TestStrictCaptureFirstFailureSourceWins(t *testing.T) {
	for _, order := range []string{"cfs", "csf", "fcs", "fsc", "scf", "sfc"} {
		t.Run(order, func(t *testing.T) {
			c := newCapture()
			d := &queueDevice{failure: c.failure}
			stopErr := errors.New("native stop")
			c.device = captureNativeStub{stop: func() error { return stopErr }}
			var first error
			for _, source := range order {
				switch source {
				case 'c':
					d.recordCallbackError(-1)
				case 'f':
					c.fail(captureFaultOverflow)
				case 's':
					_ = c.Stop()
				}
				select {
				case <-c.Failure():
				default:
					t.Fatal("failure not published")
				}
				if first == nil {
					first = c.Err()
					if first == nil {
						t.Fatal("missing first failure")
					}
				} else if got := c.Err(); got.Error() != first.Error() {
					t.Fatalf("failure changed from %v to %v", first, got)
				}
			}
		})
	}
}
