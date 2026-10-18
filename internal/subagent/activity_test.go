package subagent

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestActivityFromFold(t *testing.T) {
	parent := event.NewID()
	var got []event.Event
	w := &waiter{
		child:  event.NewID(),
		target: &target{machine: "local"},
		call: tool.Call{
			Session:       parent,
			ChildActivity: func(e event.Event) { got = append(got, e) },
		},
	}
	call := func(seq uint64, id string) event.Event {
		return event.Event{Seq: seq, Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{
				Role: llm.Assistant,
				Text: "private prose",
				ToolCalls: []llm.ToolCall{
					{ID: id, Name: "shell", Arguments: []byte(`{"command":"echo hello"}`)},
				},
			},
		}}
	}
	result := func(seq uint64, id string) event.Event {
		return event.Event{Seq: seq, Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.Tool, ToolCallID: id, Text: "private output"},
			Failed:  true,
		}}
	}
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{
			ID: w.child, Parent: &event.Parent{Session: parent, Call: "start"},
		}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		call(3, "replayed"),
		result(4, "replayed"),
		{Type: event.TypeLive, Live: &event.Live{}},
		call(5, "live"),
		{Type: event.TypeChildActivity, ChildActivity: &event.ChildActivity{Child: "grandchild"}},
		result(6, "live"),
	}
	for _, e := range events {
		if err := w.handle(e); err != nil {
			t.Fatal(err)
		}
	}
	if len(got) != 1 {
		t.Fatalf("got %d activities, want only the live result", len(got))
	}
	a := got[0].ChildActivity
	if got[0].Seq != 0 || a.Child != w.child || a.Machine != "local" ||
		a.Tool != "shell" || a.Hint != "echo hello" || !a.Failed {
		t.Fatal(got[0])
	}
}
