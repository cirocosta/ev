package term

import (
	"bytes"
	"strings"
	"testing"

	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestLatestRowsBounded(t *testing.T) {
	var out bytes.Buffer
	e := NewEditor(&out, 20, 8)
	e.SetStatus("running")
	e.SetDraft(strings.Repeat("draft\n", 10))
	e.SetLatest(strings.Repeat("long output line\n", 100) + "last")
	e.Draw()
	if e.painted >= e.lines {
		t.Fatalf("painted %d rows in %d lines", e.painted, e.lines)
	}
	e.SetDraft("")
	if !strings.Contains(out.String(), "omitted") || !strings.Contains(out.String(), "last") {
		t.Fatal("missing overflow or tail")
	}
}

type latestSink struct {
	bytes.Buffer
	expanded string
}

func (s *latestSink) SetLatest(text string) { s.expanded = text }

func TestLatestReplayAndReplacement(t *testing.T) {
	events := []event.Event{
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				Role: llm.Assistant,
				Text: "full prose\nkeep this",
				ToolCalls: []llm.ToolCall{
					{ID: "a", Name: "shell", Arguments: []byte(`{"command":"echo hi"}`)},
				},
			},
		},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				Role:       llm.Tool,
				ToolCallID: "a",
				Text:       `{"id":"p1","output":"hi\n","exit_code":0}`,
			},
		},
		{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{}},
	}
	var first latestSink
	v := NewView(&first, ViewOptions{})
	for _, e := range events {
		if err := v.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if !strings.Contains(first.String(), "shell") {
		t.Fatal("tool summary not committed")
	}
	if first.expanded != "" {
		t.Fatal("tool output expanded")
	}
	var replay latestSink
	r := NewView(&replay, ViewOptions{})
	for _, e := range events {
		if err := r.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if first.String() != replay.String() || first.expanded != replay.expanded {
		t.Fatal("replay differs")
	}
	if err := v.Close(); err != nil {
		t.Fatal(err)
	}
	if err := v.Close(); err != nil {
		t.Fatal(err)
	}
	if strings.Count(first.String(), "shell") != 1 || first.expanded != "" {
		t.Fatal("final summary not committed exactly once")
	}
}

func TestLatestNarrowScreen(t *testing.T) {
	for _, width := range []int{8, 19, 40} {
		s := newScreen(width, 8)
		e := NewEditor(s, width, 8)
		e.SetStatus("running")
		e.SetQueued([]string{"one", "two"})
		e.SetNotice("notice")
		e.SetLatest(strings.Repeat("界\twide output\n", 100) + "tail")
		for range 10 {
			e.Draw()
			if e.painted >= 8 {
				t.Fatal("live region overflow")
			}
		}
		e.SetQueued(nil)
		e.SetNotice("")
		e.SetStatus("")
		e.Draw()
		if e.painted >= 8 {
			t.Fatal("live region overflow after shrink")
		}
	}
}

func TestShellPollArgumentsStayCollapsed(t *testing.T) {
	var s latestSink
	v := NewView(&s, ViewOptions{})
	err := v.Apply(
		event.Event{
			Type: event.TypeMessage,
			Message: &event.Message{
				Role: llm.Assistant,
				ToolCalls: []llm.ToolCall{
					{
						ID:        "a",
						Name:      "shell",
						Arguments: []byte(`{"action":"poll","id":"sh1","yield_ms":30000}`),
					},
				},
			},
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	if s.expanded != "" {
		t.Fatal(s.expanded)
	}
}

func TestStreamedTextShowsInTheLiveRegion(t *testing.T) {
	var out bytes.Buffer
	e := NewEditor(&out, 20, 0)
	v := NewView(e, ViewOptions{})
	apply := func(e event.Event) {
		t.Helper()
		if err := v.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	apply(event.Event{Type: event.TypeLive, Live: &event.Live{Text: "an answer "}})
	apply(event.Event{Type: event.TypeText, Text: &event.Text{
		Offset: 10, Delta: "that wraps on a narrow terminal",
	}})
	if !strings.Contains(e.latest, "an answer that") || !strings.Contains(e.latest, "\n") {
		t.Fatalf("latest = %q", e.latest)
	}
	if strings.Contains(out.String(), "\r\nan answer") {
		t.Fatal("streamed text reached the scrollback")
	}
	apply(event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.Assistant, Text: "the final answer"},
	}})
	if e.latest != "" || !strings.Contains(out.String(), "the final answer") {
		t.Fatalf("latest = %q after the message", e.latest)
	}
}
