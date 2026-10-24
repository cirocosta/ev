package event

import (
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func text(offset int, delta string) Event {
	return Event{Type: TypeText, Text: &Text{Turn: "t", Offset: offset, Delta: delta}}
}

func TestStreamedSkipsOverlapAndStopsAtAGap(t *testing.T) {
	var s Streamed
	s.Apply(Event{Type: TypeLive, Live: &Live{Text: "hello wo"}})
	// the live text was ahead of the frame.
	if !s.Apply(text(6, "world")) || s.Text != "hello world" {
		t.Fatalf("after overlap: %+v", s)
	}
	if s.Apply(text(0, "hello")) || s.Text != "hello world" {
		t.Fatalf("after a repeat: %+v", s)
	}
	if s.Apply(text(20, "lost")) || !s.Gap {
		t.Fatalf("after a gap: %+v", s)
	}
	if s.Apply(text(11, "!")) || s.Text != "hello world" {
		t.Fatalf("after the gap: %+v", s)
	}
	reply := Event{Type: TypeMessage, Message: &Message{Message: llm.Message{Role: llm.Assistant}}}
	if !s.Apply(reply) || s != (Streamed{}) {
		t.Fatalf("after the message: %+v", s)
	}
	if !s.Apply(text(0, "next")) || s.Text != "next" {
		t.Fatalf("next call: %+v", s)
	}
}
