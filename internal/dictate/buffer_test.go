package dictate

import (
	"context"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/voice/audio"
)

func TestStartupBufferRetainsAllowedDelayAndPartialTail(t *testing.T) {
	// auth/dial and session.started can each take ten seconds. Native callbacks
	// deliver 10 ms packets even though Packet's array has room for 20 ms.
	const packets = 2100
	input := make(chan audio.Packet, packets+1)
	for i := 0; i < packets; i++ {
		input <- audio.Packet{Size: 480, SampleRate: 24000, NumChannels: 1, SamplesPerChannel: 240}
	}
	input <- audio.Packet{Data: [960]byte{1, 2, 3, 4, 5, 6}, Size: 6, SampleRate: 24000, NumChannels: 1, SamplesPerChannel: 3}
	close(input)
	ctx, cancel := context.WithTimeout(context.Background(), 500*time.Millisecond)
	defer cancel()
	out := newAudioBuffer()
	done := make(chan struct{})
	go func() { feed(ctx, input, out, newUpdates()); close(done) }()
	<-done
	if ctx.Err() != nil {
		t.Fatal("capture blocked before the allowed connection/startup delay elapsed")
	}
	var bytes int
	var last []byte
	for chunk := range out {
		bytes += len(chunk.PCM)
		last = chunk.PCM
	}
	if bytes != packets*480+6 {
		t.Fatalf("lost queued audio: got %d bytes", bytes)
	}
	if string(last[len(last)-6:]) != string([]byte{1, 2, 3, 4, 5, 6}) {
		t.Fatal("lost final partial frame")
	}
}

func TestFeedStopsAtTheRecordingLimit(t *testing.T) {
	// audio that native stop delivers after the limit must not push the
	// stream past the service's 60 s cap, which fails the whole dictation.
	input := make(chan audio.Packet, 64)
	go func() {
		for range int(recordLimit/(10*time.Millisecond)) + 100 {
			input <- audio.Packet{Size: 480, SampleRate: 24000, NumChannels: 1, SamplesPerChannel: 240}
		}
		close(input)
	}()
	out := newAudioBuffer()
	go feed(context.Background(), input, out, newUpdates())
	var bytes int
	for chunk := range out {
		bytes += len(chunk.PCM)
	}
	if want := int(recordLimit/time.Second) * int(audio.SampleRate) * 2; bytes != want {
		t.Fatalf("fed %d bytes, want the limit's %d", bytes, want)
	}
}
