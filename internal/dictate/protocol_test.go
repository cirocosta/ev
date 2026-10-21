package dictate

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"os"
	"reflect"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/dictate/transcription"
)

func TestSharedWireFixtures(t *testing.T) {
	// the viewer consumes the same frames; compare fields, not JSON key order.
	fixture, err := os.ReadFile("testdata/stdio.ndjson")
	if err != nil {
		t.Fatal(err)
	}
	silent, speaking := 0.0, 0.5
	text := "say \"hello\"\n世界"
	events := []event{
		{Type: "ready", Source: "microphone"},
		{Type: "preview", Text: ""},
		{Type: "preview", Text: text},
		{Type: "level", Level: &silent},
		{Type: "level", Level: &speaking},
		{Type: "finishing"},
		{Type: "final", Text: text},
		{Type: "final", Text: ""},
		{Type: "error", Error: "Microphone unavailable. Try again."},
	}
	lines := bytes.Split(bytes.TrimSpace(fixture), []byte("\n"))
	if len(lines) != len(events) {
		t.Fatalf("got %d fixture frames, want %d", len(lines), len(events))
	}
	for i, e := range events {
		t.Run(e.Type, func(t *testing.T) {
			encoded, err := json.Marshal(e)
			if err != nil {
				t.Fatal(err)
			}
			var got, want map[string]any
			if err := json.Unmarshal(encoded, &got); err != nil {
				t.Fatal(err)
			}
			if err := json.Unmarshal(lines[i], &want); err != nil {
				t.Fatal(err)
			}
			if !reflect.DeepEqual(got, want) {
				t.Fatalf("frame %s, want %s", encoded, lines[i])
			}
		})
	}
}

func TestWirePreservesEmptyTranscriptAndSilentLevel(t *testing.T) {
	var out bytes.Buffer
	encode := json.NewEncoder(&out).Encode
	u := newUpdates()
	u.text("")
	u.volume(0)
	if err := u.flush(encode); err != nil {
		t.Fatal(err)
	}
	if err := terminal(encode, "", nil); err != nil {
		t.Fatal(err)
	}
	decoder := json.NewDecoder(&out)
	for _, field := range []string{"text", "level", "text"} {
		var frame map[string]json.RawMessage
		if err := decoder.Decode(&frame); err != nil {
			t.Fatal(err)
		}
		if _, ok := frame[field]; !ok {
			t.Fatalf("required %s omitted from %s", field, frame)
		}
	}
}

func TestRecordingLimitAutomaticallyFinalizes(t *testing.T) {
	f := newFakeCapture()
	deps := depsFor(f)
	deps.recording = 20 * time.Millisecond
	h := startHarness(t, deps)
	if h.next(t).Type != "ready" {
		t.Fatal("not ready")
	}
	if e := h.next(t); e.Type != "finishing" {
		t.Fatal(e)
	}
	if e := h.next(t); e.Type != "final" || e.Text != "confirmed" {
		t.Fatal(e)
	}
	h.wait(t)
}

func TestEOFCancelsWhileNativeStopIsPending(t *testing.T) {
	f := newFakeCapture()
	gate := make(chan struct{})
	defer close(gate)
	f.stopGate = gate
	deps := depsFor(f)
	result := make(chan struct{})
	deps.stream = func(ctx context.Context, _ <-chan transcription.Audio, _ func(string)) (string, error) {
		select {
		case <-ctx.Done():
			return "", ctx.Err()
		case <-result:
			return "confirmed", nil
		}
	}
	h := startHarness(t, deps)
	if h.next(t).Type != "ready" {
		t.Fatal("not ready")
	}
	h.command(t, "finish")
	select {
	case <-f.stopping:
	case <-time.After(time.Second):
		t.Fatal("native stop did not begin")
	}
	close(result)
	_ = h.in.Close()
	h.wait(t)
	var e event
	if err := h.out.Decode(&e); err != io.EOF {
		t.Fatalf("event after cancellation: %+v (%v)", e, err)
	}
}

func TestControlRejectsUnknownAndOversizedLines(t *testing.T) {
	for _, line := range []string{"hello", string(bytes.Repeat([]byte("x"), 128))} {
		f := newFakeCapture()
		h := startHarness(t, depsFor(f))
		if h.next(t).Type != "ready" {
			t.Fatal("not ready")
		}
		// an oversized token is rejected before the reader consumes its tail.
		// write concurrently, as a real pipe has independent endpoints.
		written := make(chan struct{})
		go func() {
			_, _ = io.WriteString(h.in, line+"\n")
			close(written)
		}()
		if e := h.next(t); e.Type != "error" {
			t.Fatal(e)
		}
		h.wait(t)
		_ = h.in.Close()
		<-written
	}
}

func TestErrorsSayWhatToDo(t *testing.T) {
	for in, want := range map[string]string{
		"dictation event limit exceeded":                   "dictation event limit exceeded; try again",
		"dictation authentication failed; run codex login": "dictation authentication failed; run codex login",
		"dictation did not finish in time; try again":      "dictation did not finish in time; try again",
	} {
		if got := nextStep(in); got != want {
			t.Errorf("nextStep(%q) = %q, want %q", in, got, want)
		}
	}
}
