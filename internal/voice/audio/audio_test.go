package audio

import (
	"bytes"
	"sync"
	"testing"
	"time"
)

func frame(value byte) Chunk {
	return Chunk{bytes.Repeat([]byte{value}, frameBytes), SampleRate, Channels, FrameSamples}
}

func testDesktop(t *testing.T) *desktop {
	t.Helper()
	d := newDesktop()
	t.Cleanup(func() {
		if err := d.Close(); err != nil {
			t.Error(err)
		}
	})
	return d
}

func TestImmediatePartialPlaybackIndependentOfCapture(t *testing.T) {
	d := testDesktop(t)
	if err := d.Play(frame(7)); err != nil {
		t.Fatal(err)
	}
	out := make([]byte, 240)
	for range 4 {
		d.playbackCallback(out, nil, 120)
		if !bytes.Equal(out, bytes.Repeat([]byte{7}, 240)) {
			t.Fatal("partial cursor lost PCM")
		}
	}
	d.playbackCallback(out, nil, 120)
	if !bytes.Equal(out, make([]byte, 240)) {
		t.Fatal("underrun not silent")
	}
	// no threshold or rebuffer after an underrun.
	if err := d.Play(frame(9)); err != nil {
		t.Fatal(err)
	}
	d.playbackCallback(out, nil, 120)
	if out[0] != 9 {
		t.Fatal("fresh PCM delayed after underrun")
	}
}

func TestInterruptFlushesPartialAndQueued(t *testing.T) {
	d := testDesktop(t)
	_ = d.Play(frame(7))
	_ = d.Play(frame(8))
	out := make([]byte, 240)
	d.playbackCallback(out, nil, 120)
	d.Interrupt()
	_ = d.Play(frame(9))
	d.playbackCallback(out, nil, 120)
	if !bytes.Equal(out, bytes.Repeat([]byte{9}, 240)) {
		t.Fatal("old queued or partial PCM survived")
	}
}

func TestPlaybackBounded(t *testing.T) {
	d := testDesktop(t)
	for range queueFrames {
		if err := d.Play(frame(1)); err != nil {
			t.Fatal(err)
		}
	}
	if err := d.Play(frame(2)); err != nil {
		t.Fatalf("ordinary overflow is not terminal: %v", err)
	}
	if len(d.playback) != queueFrames || d.PlaybackDroppedFrames() != 1 {
		t.Fatalf(
			"overflow not bounded: pending=%d dropped=%d",
			len(d.playback),
			d.PlaybackDroppedFrames(),
		)
	}
	if err := d.Play(Chunk{}); err == nil {
		t.Fatal("invalid PCM admitted")
	}
}

func TestCaptureIndependentClockAndMuteResetsPartial(t *testing.T) {
	d := testDesktop(t)
	// half a frame before mute must not be combined with audio after unmute.
	d.captureCallback(nil, bytes.Repeat([]byte{1}, frameBytes/2), 240)
	d.SetMuted(true)
	d.SetMuted(false)
	d.captureCallback(nil, bytes.Repeat([]byte{2}, frameBytes/2), 240)
	d.captureCallback(nil, bytes.Repeat([]byte{2}, frameBytes/2), 240)
	select {
	case c := <-d.Captured():
		if err := validate(c); err != nil {
			t.Fatal(err)
		}
		if !bytes.Equal(c.Data, bytes.Repeat([]byte{2}, frameBytes)) {
			t.Fatal("capture partial survived mute")
		}
	case <-time.After(time.Second):
		t.Fatal("capture depends on playback")
	}
	d.SetMuted(true)
	d.captureCallback(nil, frame(3).Data, FrameSamples)
	select {
	case <-d.Captured():
		t.Fatal("muted capture escaped")
	default:
	}
}

func TestCloseConcurrentWithControls(t *testing.T) {
	d := newDesktop()
	var wg sync.WaitGroup
	for range 4 {
		wg.Go(func() {
			for range 100 {
				_ = d.Play(frame(1))
				d.Interrupt()
				d.SetMuted(true)
				d.SetMuted(false)
			}
		})
	}
	if err := d.Close(); err != nil {
		t.Fatal(err)
	}
	wg.Wait()
	if _, ok := <-d.Captured(); ok {
		t.Fatal("capture not closed")
	}
	if err := d.Play(frame(1)); err == nil {
		t.Fatal("closed playback accepted")
	}
	select {
	case <-d.Failure():
		t.Fatal("normal close signaled failure")
	default:
	}
}

func TestCallbacksAllocateNothing(t *testing.T) {
	d := testDesktop(t)
	out := make([]byte, nativeBufferBytes)
	in := make([]byte, nativeBufferBytes)
	d.SetMuted(true)
	if n := testing.AllocsPerRun(
		100,
		func() { d.playbackCallback(out, nil, 240); d.captureCallback(nil, in, 240) },
	); n != 0 {
		t.Fatalf("callback allocations: %v", n)
	}
}

func TestActiveCallbacksAllocateNothing(t *testing.T) {
	// isolate native callbacks from worker allocations while exercising PCM
	// consumption and both successful and overflowing capture handoffs.
	d := &desktop{
		playback:     make(chan playbackPacket, queueFrames),
		captureInput: make(chan packet, 4),
	}
	p := playbackPacket{chunk: frame(7)}
	out := make([]byte, frameBytes)
	in := make([]byte, nativeBufferBytes)
	allocations := testing.AllocsPerRun(100, func() {
		d.playback <- p
		d.playbackCallback(out, nil, FrameSamples)
		d.captureCallback(nil, in, uint32(nativeBufferSamples))
	})
	if allocations != 0 {
		t.Fatalf("active callback allocations: %v", allocations)
	}
}

func TestOverflowPreservesPartialAndNewestOrder(t *testing.T) {
	d := testDesktop(t)
	if err := d.Play(frame(99)); err != nil {
		t.Fatal(err)
	}
	out := make([]byte, frameBytes/2)
	d.playbackCallback(out, nil, FrameSamples/2)
	for value := byte(1); value <= queueFrames+3; value++ {
		if err := d.Play(frame(value)); err != nil {
			t.Fatal(err)
		}
	}
	if d.PlaybackDroppedFrames() != 3 {
		t.Fatalf("drops=%d", d.PlaybackDroppedFrames())
	}
	// overflow cannot evict the callback's partly consumed frame.
	d.playbackCallback(out, nil, FrameSamples/2)
	if !bytes.Equal(out, bytes.Repeat([]byte{99}, len(out))) {
		t.Fatal("partial frame evicted")
	}
	out = make([]byte, frameBytes)
	for value := byte(4); value <= queueFrames+3; value++ {
		d.playbackCallback(out, nil, FrameSamples)
		if !bytes.Equal(out, bytes.Repeat([]byte{value}, len(out))) {
			t.Fatalf("pending frame order lost at %d: first byte=%d", value, out[0])
		}
	}
	// interruption still invalidates both the partial cursor and overflow queue.
	for range queueFrames + 1 {
		if err := d.Play(frame(88)); err != nil {
			t.Fatal(err)
		}
	}
	d.playbackCallback(out[:frameBytes/2], nil, FrameSamples/2)
	d.Interrupt()
	if err := d.Play(frame(77)); err != nil {
		t.Fatal(err)
	}
	d.playbackCallback(out, nil, FrameSamples)
	if !bytes.Equal(out, bytes.Repeat([]byte{77}, len(out))) {
		t.Fatal("old generation survived overflow and interrupt")
	}
	if d.PlaybackDroppedFrames() != 4 {
		t.Fatal("interrupt counted as overflow")
	}
}

func TestMuteDoesNotWaitForNativeControl(t *testing.T) {
	d := testDesktop(t)
	d.control.Lock()
	finished := make(chan struct{})
	go func() { d.SetMuted(true); close(finished) }()
	select {
	case <-finished:
		d.control.Unlock()
	case <-time.After(time.Second):
		d.control.Unlock()
		<-finished
		t.Fatal("mute waited for playback control")
	}
	if !d.muted.Load() {
		t.Fatal("mute not applied")
	}
}

func TestPlaybackOverflowConcurrentWithRenderAndInterrupt(t *testing.T) {
	d := testDesktop(t)
	var wg sync.WaitGroup
	wg.Go(func() {
		for range 500 {
			if err := d.Play(frame(1)); err != nil {
				t.Error(err)
			}
		}
	})
	wg.Go(func() {
		out := make([]byte, frameBytes/2)
		for range 500 {
			d.playbackCallback(out, nil, FrameSamples/2)
		}
	})
	wg.Go(func() {
		for range 100 {
			d.Interrupt()
		}
	})
	wg.Wait()
	d.Interrupt()
	if err := d.Play(frame(7)); err != nil {
		t.Fatal(err)
	}
	out := make([]byte, frameBytes)
	d.playbackCallback(out, nil, FrameSamples)
	if !bytes.Equal(out, bytes.Repeat([]byte{7}, len(out))) {
		t.Fatal("stale frame survived concurrent interruption")
	}
}

func TestQueueFailureSignal(t *testing.T) {
	f := newFakeQueue("")
	failure := newQueueFailure()
	native, err := newQueueDeviceWithFailure(
		&f.api,
		nativePlayback,
		func([]byte, []byte, uint32) {},
		failure,
	)
	if err != nil {
		t.Fatal(err)
	}
	d := native.(*queueDevice)
	d.recordCallbackError(-50)
	d.recordCallbackError(-51)
	select {
	case <-failure.ready:
	default:
		t.Fatal("missing terminal signal")
	}
	if err := failure.err(); err == nil || err.Error() != "audio callback: OSStatus -50" {
		t.Fatalf("first failure lost: %v", err)
	}
	_ = d.Uninit()
}
