package session

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// stream sends deltas a pause apart, then answers with their text.
func stream(deltas []string, pause time.Duration) step {
	return func(_ context.Context, _ llm.Request, s llm.Stream) (llm.Response, error) {
		for _, d := range deltas {
			s.Text(d)
			time.Sleep(pause)
		}
		text := strings.Join(deltas, "")
		return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: text}}, nil
	}
}

// collect returns the text frames before the first assistant message,
// and that message.
func collect(t *testing.T, sub *Subscription) ([]*event.Text, event.Event) {
	t.Helper()
	var frames []*event.Text
	for {
		var e event.Event
		select {
		case e = <-sub.C:
		case <-time.After(10 * time.Second):
			t.Fatal("timed out waiting for the message")
		}
		switch {
		case e.Type == event.TypeText:
			frames = append(frames, e.Text)
		case e.Type == event.TypeMessage && e.Message.Role == llm.Assistant:
			return frames, e
		}
	}
}

func TestStreamedTextPrecedesItsMessage(t *testing.T) {
	deltas := strings.SplitAfter(strings.Repeat("word ", 40), " ")
	h := newHarness(t, stream(deltas, 0))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "go")
	turn := await(t, sub, event.TypeTurnStart).TurnStart.ID
	var got event.Streamed
	frames, message := collect(t, sub)
	for _, f := range frames {
		got.Apply(event.Event{Type: event.TypeText, Text: f})
	}
	if got.Gap || got.Text != message.Message.Text {
		t.Fatalf("streamed %q, message %q", got.Text, message.Message.Text)
	}
	if frames[0].Turn != turn || frames[0].Offset != 0 {
		t.Fatalf("first frame = %+v", frames[0])
	}
	// deltas sent at once go out in one frame.
	if len(frames) > 2 {
		t.Fatalf("%d frames for an instant stream", len(frames))
	}
}

func TestStreamedTextIsCoalesced(t *testing.T) {
	deltas := make([]string, 50)
	for i := range deltas {
		deltas[i] = "x"
	}
	h := newHarness(t, stream(deltas, 4*time.Millisecond))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "go")
	frames, message := collect(t, sub)
	// 50 deltas over at least 200ms make at most about 200/40 frames.
	if len(frames) < 2 || len(frames) > 15 {
		t.Fatalf("%d frames for 50 deltas", len(frames))
	}
	offset := 0
	for _, f := range frames {
		if f.Offset != offset {
			t.Fatalf("frame at %d, want %d", f.Offset, offset)
		}
		offset += len(f.Delta)
	}
	if offset != len(message.Message.Text) {
		t.Fatalf("frames end at %d of %d", offset, len(message.Message.Text))
	}
}

func TestAttachMidStreamSeesTheText(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	h := newHarness(
		t,
		func(_ context.Context, _ llm.Request, s llm.Stream) (llm.Response, error) {
			s.Text("so far ")
			close(started)
			<-release
			s.Text("and the rest")
			return llm.Response{Message: llm.Message{
				Role: llm.Assistant, Text: "so far and the rest",
			}}, nil
		},
	)
	s := h.create(event.FullAccess)
	submit(t, s, "a", event.Queue, "go")
	<-started
	sub := subscribe(t, s)
	if sub.Live.Text != "so far " {
		t.Fatalf("live text = %q", sub.Live.Text)
	}
	got := event.Streamed{}
	got.Apply(event.Event{Type: event.TypeLive, Live: &sub.Live})
	close(release)
	frames, message := collect(t, sub)
	for _, f := range frames {
		got.Apply(event.Event{Type: event.TypeText, Text: f})
	}
	if got.Gap || got.Text != message.Message.Text {
		t.Fatalf("streamed %q, message %q", got.Text, message.Message.Text)
	}
	if got.Apply(message); got.Text != "" {
		t.Fatalf("text after the message = %q", got.Text)
	}
}

func TestFullLogPreservesStreamedText(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := event.NewID()
	s.mu.Lock()
	err := s.appendLocked(
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: id}},
	)
	// isolate the size boundary without filling a physical 64 MiB log.
	s.journal.size = maxLogBytes
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	const text = "important streamed answer"
	host := &turn{s: s, id: id}
	host.Text(text)
	err = host.Record(event.Message{Message: llm.Message{Role: llm.Assistant, Text: text}})
	if !errors.Is(err, errLogFull) {
		t.Fatalf("record = %v, want full log", err)
	}
	s.mu.Lock()
	endErr := s.endTurnLocked(id, llm.Usage{}, err)
	s.mu.Unlock()
	if endErr != nil {
		t.Fatal(endErr)
	}
	state := h.reload(s).snapshot()
	if state.Turn != "" || len(state.Messages) != 1 {
		t.Fatalf(
			"reloaded turn = %q, messages = %+v; want the interrupted answer",
			state.Turn,
			state.Messages,
		)
	}
	message := state.Messages[0]
	if message.Role != llm.Assistant || message.Text != text || !message.Interrupted {
		t.Fatalf("reloaded message = %+v, want interrupted %q", message, text)
	}
}

func TestInterruptClearsTheStreamedText(t *testing.T) {
	started := make(chan struct{})
	h := newHarness(t, hold("half an ans", started, nil))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "go")
	<-started
	var got event.Streamed
	if e := await(t, sub, event.TypeText); !got.Apply(e) || got.Text != "half an ans" {
		t.Fatalf("streamed %q", got.Text)
	}
	if err := s.Interrupt("a", s.snapshot().Turn); err != nil {
		t.Fatal(err)
	}
	message := await(t, sub, event.TypeMessage)
	if !message.Message.Interrupted || !got.Apply(message) || got.Text != "" {
		t.Fatalf("message %+v left %q", message.Message, got.Text)
	}
	await(t, sub, event.TypeTurnEnd)
	if live := subscribe(t, s).Live; live.Text != "" {
		t.Fatalf("live text after the turn = %q", live.Text)
	}
}
