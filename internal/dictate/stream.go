package dictate

import (
	"context"
	"math"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/dictate/transcription"
	"github.com/cirocosta/ev/internal/voice/audio"
)

// updates coalesces replaceable telemetry instead of queuing one UI message per
// audio callback or transcript revision. Only the attempt goroutine writes out.
type updates struct {
	mu      sync.Mutex
	changed chan struct{}
	preview *string
	level   *float64
}

func newUpdates() *updates { return &updates{changed: make(chan struct{}, 1)} }

func (u *updates) notify() {
	select {
	case u.changed <- struct{}{}:
	default:
	}
}

func (u *updates) text(text string) {
	u.mu.Lock()
	u.preview = &text
	u.mu.Unlock()
	u.notify()
}

func (u *updates) volume(level float64) {
	u.mu.Lock()
	u.level = &level
	u.mu.Unlock()
	u.notify()
}

func (u *updates) flush(encode func(any) error) error {
	u.mu.Lock()
	text, level := u.preview, u.level
	u.preview, u.level = nil, nil
	u.mu.Unlock()
	if text != nil {
		if err := encode(event{Type: "preview", Text: *text}); err != nil {
			return err
		}
	}
	if level != nil {
		return encode(event{Type: "level", Level: level})
	}
	return nil
}

func transcribe(ctx context.Context, capture audio.Capture,
	stream func(context.Context, <-chan transcription.Audio, func(string)) (string, error),
	updates *updates,
) <-chan outcome {
	audioIn := newAudioBuffer()
	result := make(chan outcome, 1)
	go feed(ctx, capture.Captured(), audioIn, updates)
	go func() {
		text, err := stream(ctx, audioIn, updates.text)
		result <- outcome{text, err}
	}()
	return result
}

func newAudioBuffer() chan transcription.Audio {
	// retain at most one recording (about 3 MB), even while auth and startup
	// consume their full deadlines. Frame aggregation makes this a time budget,
	// independent of the native callback's 10 ms packets or partial packets.
	const frameDuration = time.Second * time.Duration(audio.FrameSamples) / time.Duration(audio.SampleRate)
	return make(chan transcription.Audio, int(recordLimit/frameDuration)+1)
}

// levelFrames is how many 20 ms frames one level update covers: the
// meter needs no more than about 16 updates a second.
const levelFrames = 3

// feed groups captured packets into 20 ms frames for the stream. It stops
// at the recording limit: audio that native stop still delivers after it
// would push the stream past the service's cap and fail the dictation.
// It keeps draining past the limit, so capture never overflows.
func feed(
	ctx context.Context,
	captured <-chan audio.Packet,
	out chan<- transcription.Audio,
	updates *updates,
) {
	defer close(out)
	f := framer{ctx: ctx, out: out, updates: updates}
	f.reset()
	left := int(recordLimit/time.Second) * int(audio.SampleRate) * 2
	for {
		chunk, ok := nextPacket(ctx, captured)
		if !ok {
			break
		}
		data := chunk.Data[:min(chunk.Size, left)]
		left -= len(data)
		if !f.add(data) {
			return
		}
	}
	if len(f.frame) > 0 {
		f.send()
	}
}

// framer fills one owned frame at a time and sends it whole.
type framer struct {
	ctx     context.Context
	out     chan<- transcription.Audio
	updates *updates
	frame   []byte
	frames  int
	loudest float64
}

const frameBytes = int(audio.FrameSamples) * 2

func (f *framer) reset() { f.frame = make([]byte, 0, frameBytes) }

func (f *framer) add(data []byte) bool {
	for len(data) > 0 {
		n := min(len(data), frameBytes-len(f.frame))
		f.frame = append(f.frame, data[:n]...)
		data = data[n:]
		if len(f.frame) == frameBytes && !f.send() {
			return false
		}
	}
	return true
}

func (f *framer) send() bool {
	f.loudest = max(f.loudest, level(f.frame))
	if f.frames++; f.frames%levelFrames == 0 {
		f.updates.volume(f.loudest)
		f.loudest = 0
	}
	frame := transcription.Audio{PCM: f.frame, SampleRate: int(audio.SampleRate)}
	f.reset()
	return sendAudio(f.ctx, f.out, frame)
}

func nextPacket(ctx context.Context, captured <-chan audio.Packet) (audio.Packet, bool) {
	select {
	case <-ctx.Done():
		return audio.Packet{}, false
	case packet, ok := <-captured:
		return packet, ok
	}
}

func sendAudio(
	ctx context.Context,
	out chan<- transcription.Audio,
	frame transcription.Audio,
) bool {
	select {
	case <-ctx.Done():
		return false
	case out <- frame:
		return true
	}
}

// level is the raw RMS of pcm, 0 to 1, as voice level frames carry it:
// the viewer maps it to loudness.
func level(pcm []byte) float64 {
	if len(pcm) < 2 {
		return 0
	}
	var sum float64
	for i := 0; i+1 < len(pcm); i += 2 {
		sample := float64(int16(uint16(pcm[i])|uint16(pcm[i+1])<<8)) / 32768
		sum += sample * sample
	}
	return math.Min(1, math.Sqrt(sum/float64(len(pcm)/2)))
}
