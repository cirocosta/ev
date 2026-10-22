package dictate

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/dictate/transcription"
	"github.com/cirocosta/ev/internal/voice/audio"
)

type fakeCapture struct {
	packets  chan audio.Packet
	failure  chan struct{}
	stopped  chan struct{}
	stopping chan struct{}
	once     sync.Once
	stopErr  error
	fault    error
	stopGate <-chan struct{}
}

func newFakeCapture() *fakeCapture {
	return &fakeCapture{
		packets:  make(chan audio.Packet, 8),
		failure:  make(chan struct{}),
		stopped:  make(chan struct{}),
		stopping: make(chan struct{}),
	}
}
func (f *fakeCapture) Captured() <-chan audio.Packet { return f.packets }
func (f *fakeCapture) Failure() <-chan struct{}      { return f.failure }
func (f *fakeCapture) Err() error                    { return f.fault }
func (f *fakeCapture) Stop() error {
	f.once.Do(func() {
		close(f.stopping)
		if f.stopGate != nil {
			<-f.stopGate
		}
		close(f.packets)
		close(f.stopped)
	})
	return f.stopErr
}

type harness struct {
	in     *io.PipeWriter
	out    *json.Decoder
	done   <-chan error
	cancel context.CancelFunc
}

func startHarness(t *testing.T, deps dependencies) *harness {
	t.Helper()
	in, control := io.Pipe()
	output, out := io.Pipe()
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() {
		done <- run(ctx, in, out, deps)
		_ = out.Close()
	}()
	h := &harness{control, json.NewDecoder(output), done, cancel}
	t.Cleanup(func() { cancel(); _ = control.Close(); _ = in.Close(); _ = output.Close() })
	return h
}

func depsFor(f *fakeCapture) dependencies {
	return dependencies{
		open: func() (audio.Capture, error) { return f, nil },
		stream: func(ctx context.Context, in <-chan transcription.Audio, preview func(string)) (string, error) {
			for {
				select {
				case <-ctx.Done():
					return "", ctx.Err()
				case _, ok := <-in:
					if !ok {
						return "confirmed", nil
					}
					preview("provisional")
				}
			}
		},
		startup:   time.Second,
		recording: time.Second,
		finishing: time.Second,
	}
}

func (h *harness) next(t *testing.T) event {
	t.Helper()
	var e event
	if err := h.out.Decode(&e); err != nil {
		t.Fatal(err)
	}
	return e
}

func (h *harness) wait(t *testing.T) {
	t.Helper()
	select {
	case err := <-h.done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("helper did not terminate")
	}
}

func (h *harness) command(t *testing.T, cmd string) {
	t.Helper()
	if _, err := io.WriteString(h.in, cmd+"\n"); err != nil {
		t.Fatal(err)
	}
}

func TestFinishDrainsPartialAndCommitsOnlyConfirmedText(t *testing.T) {
	f := newFakeCapture()
	deps := depsFor(f)
	seen := make(chan []byte, 1)
	deps.stream = func(_ context.Context, in <-chan transcription.Audio, preview func(string)) (string, error) {
		var pcm []byte
		for frame := range in {
			pcm = append(pcm, frame.PCM...)
			preview("revised")
		}
		seen <- pcm
		return "confirmed", nil
	}
	h := startHarness(t, deps)
	if got := h.next(t).Type; got != "ready" {
		t.Fatal(got)
	}
	f.packets <- audio.Packet{Data: [960]byte{1, 2, 3, 4, 5, 6}, Size: 6, SampleRate: 24000, NumChannels: 1, SamplesPerChannel: 3}
	h.command(t, "finish")
	for {
		e := h.next(t)
		if e.Type == "final" {
			if e.Text != "confirmed" {
				t.Fatal(e)
			}
			break
		}
		if e.Type == "error" {
			t.Fatal(e)
		}
	}
	h.wait(t)
	if got := <-seen; string(got) != string([]byte{1, 2, 3, 4, 5, 6}) {
		t.Fatalf("lost partial PCM: %v", got)
	}
}

func TestFailureNeverCommitsRecoveryText(t *testing.T) {
	for _, source := range []string{"stream", "stop", "capture"} {
		t.Run(source, func(t *testing.T) {
			f := newFakeCapture()
			deps := depsFor(f)
			switch source {
			case "stream":
				deps.stream = func(context.Context, <-chan transcription.Audio, func(string)) (string, error) {
					return "unsafe recovery", errors.New("stream failed")
				}
			case "stop":
				f.stopErr = errors.New("stop failed")
			case "capture":
				f.fault = errors.New("capture failed")
			}
			h := startHarness(t, deps)
			if h.next(t).Type != "ready" {
				t.Fatal("not ready")
			}
			if source != "stream" {
				h.command(t, "finish")
			}
			e := h.next(t)
			if e.Type != "error" || e.Text != "" || !strings.Contains(e.Error, "failed") {
				t.Fatal(e)
			}
			h.wait(t)
		})
	}
}

func TestFailureDeliversLatestPreviewBeforeError(t *testing.T) {
	for range 32 {
		f := newFakeCapture()
		deps := depsFor(f)
		deps.stream = func(_ context.Context, _ <-chan transcription.Audio, preview func(string)) (string, error) {
			preview("captured words")
			return "captured words", errors.New("stream failed")
		}
		h := startHarness(t, deps)
		if h.next(t).Type != "ready" {
			t.Fatal("not ready")
		}
		var text string
		for {
			e := h.next(t)
			if e.Type == "preview" {
				text = e.Text
			}
			if e.Type == "error" {
				if text != "captured words" {
					t.Fatalf("lost pending preview before error: %q", text)
				}
				break
			}
		}
		h.wait(t)
	}
}

type captureErrorHook struct {
	*fakeCapture
	err func() error
}

func (c captureErrorHook) Err() error { return c.err() }

type eventWriterFunc func([]byte) (int, error)

func (f eventWriterFunc) Write(p []byte) (int, error) { return f(p) }

func TestPendingPreviewAtCaptureErrorBoundary(t *testing.T) {
	writeErr := errors.New("preview output failed")
	for _, tc := range []struct {
		name       string
		captureErr error
		writeErr   error
		wantTypes  string
	}{
		{"capture failure", errors.New("capture failed"), nil, "ready,preview,error"},
		{"canceled", context.Canceled, nil, "ready"},
		{"output failure", errors.New("capture failed"), writeErr, "ready,preview"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			f := newFakeCapture()
			deps := depsFor(f)
			callbacks := make(chan func(string), 1)
			deps.stream = func(ctx context.Context, _ <-chan transcription.Audio, preview func(string)) (string, error) {
				callbacks <- preview
				<-ctx.Done()
				return "", ctx.Err()
			}
			deps.open = func() (audio.Capture, error) {
				close(f.failure)
				return captureErrorHook{f, func() error {
					// queue only as listen returns, so its update select cannot
					// consume the preview before the final flush under test.
					preview := <-callbacks
					preview("older words")
					preview("captured words")
					return tc.captureErr
				}}, nil
			}
			var types []string
			out := eventWriterFunc(func(p []byte) (int, error) {
				var e event
				if err := json.Unmarshal(p, &e); err != nil {
					t.Fatal(err)
				}
				types = append(types, e.Type)
				if e.Type == "preview" {
					if e.Text != "captured words" {
						t.Fatalf("preview = %q", e.Text)
					}
					if tc.writeErr != nil {
						return 0, tc.writeErr
					}
				}
				if e.Type == "error" && !strings.Contains(e.Error, tc.captureErr.Error()) {
					t.Fatalf("error event = %+v", e)
				}
				return len(p), nil
			})
			in, control := io.Pipe()
			defer func() { _ = in.Close(); _ = control.Close() }()
			ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
			defer cancel()
			if err := run(ctx, in, out, deps); !errors.Is(err, tc.writeErr) {
				t.Fatalf("run error = %v, want %v", err, tc.writeErr)
			}
			if got := strings.Join(types, ","); got != tc.wantTypes {
				t.Fatalf("events = %s, want %s", got, tc.wantTypes)
			}
		})
	}
}

func TestCancelOrEOFKeepsDraftAndStopsCapture(t *testing.T) {
	for _, cancel := range []string{"cancel", "eof", "context"} {
		t.Run(cancel, func(t *testing.T) {
			f := newFakeCapture()
			h := startHarness(t, depsFor(f))
			if h.next(t).Type != "ready" {
				t.Fatal("not ready")
			}
			switch cancel {
			case "cancel":
				h.command(t, "cancel")
			case "eof":
				_ = h.in.Close()
			case "context":
				h.cancel()
			}
			h.wait(t)
			var e event
			if err := h.out.Decode(&e); err != io.EOF {
				t.Fatalf("unexpected event after cancellation: %+v, %v", e, err)
			}
			select {
			case <-f.stopped:
			case <-time.After(time.Second):
				t.Fatal("capture not stopped")
			}
		})
	}
}

func TestReleaseBeforeReadyCancelsLateCapture(t *testing.T) {
	f := newFakeCapture()
	deps := depsFor(f)
	gate := make(chan struct{})
	deps.open = func() (audio.Capture, error) { <-gate; return f, nil }
	h := startHarness(t, deps)
	h.command(t, "finish")
	h.wait(t)
	close(gate)
	select {
	case <-f.stopped:
	case <-time.After(time.Second):
		t.Fatal("late capture leaked")
	}
	var e event
	if err := h.out.Decode(&e); err != io.EOF {
		t.Fatalf("late event: %+v, %v", e, err)
	}
}

func TestPhaseDeadlinesBoundBlockedWork(t *testing.T) {
	for _, phase := range []string{"startup", "finishing", "stop"} {
		t.Run(phase, func(t *testing.T) {
			f := newFakeCapture()
			deps := depsFor(f)
			deps.startup, deps.recording, deps.finishing = 20*time.Millisecond, 20*time.Millisecond, 20*time.Millisecond
			gate := make(chan struct{})
			defer close(gate)
			switch phase {
			case "startup":
				deps.open = func() (audio.Capture, error) { <-gate; return f, nil }
			case "finishing":
				deps.stream = func(ctx context.Context, _ <-chan transcription.Audio, _ func(string)) (string, error) {
					<-ctx.Done()
					return "", ctx.Err()
				}
			case "stop":
				f.stopGate = gate
				deps.stream = func(ctx context.Context, _ <-chan transcription.Audio, _ func(string)) (string, error) {
					select {
					case <-f.stopping:
						return "confirmed", nil
					case <-ctx.Done():
						return "", ctx.Err()
					}
				}
			}
			h := startHarness(t, deps)
			if phase != "startup" {
				if h.next(t).Type != "ready" {
					t.Fatal("not ready")
				}
			}
			if phase == "finishing" || phase == "stop" {
				h.command(t, "finish")
			}
			e := h.next(t)
			if e.Type != "error" {
				t.Fatal(e)
			}
			h.wait(t)
		})
	}
}

func TestPreviewAndLevelAreCoalesced(t *testing.T) {
	u := newUpdates()
	for i := 0; i < 10000; i++ {
		u.text("latest")
		u.volume(0.5)
	}
	if len(u.changed) != 1 {
		t.Fatalf("queued %d notifications", len(u.changed))
	}
	var got []event
	if err := u.flush(func(v any) error { got = append(got, v.(event)); return nil }); err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 || got[0].Text != "latest" || got[1].Level == nil || *got[1].Level != 0.5 {
		t.Fatal(got)
	}
	if level(nil) != 0 || level([]byte{0, 0}) != 0 || level([]byte{255, 127}) < 0.999 {
		t.Fatal("invalid meter scale")
	}
}
