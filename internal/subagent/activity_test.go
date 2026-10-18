package subagent

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestActivityReplayResetOwnership(t *testing.T) {
	var got []event.Event
	w := &waiter{
		child:  "child",
		target: &target{machine: "remote"},
		call: tool.Call{
			Session:       "parent",
			ChildActivity: func(e event.Event) { got = append(got, e) },
		},
	}
	w.view.state.Session.Parent = &event.Parent{Session: "parent", Call: "original"}
	calls := []llm.ToolCall{{ID: "call", Name: "shell"}}
	e := event.Event{
		Seq:  5,
		Type: event.TypeMessage,
		Message: &event.Message{
			Message: llm.Message{Role: llm.Tool, ToolCallID: "call", Text: "secret"},
		},
	}
	w.completion(e, calls)
	if len(got) != 0 {
		t.Fatal("initial replay emitted")
	}
	w.view.state.LastSeq = 5
	if err := w.live(); err != nil {
		t.Fatal(err)
	}
	w.completion(e, calls)
	e.Seq = 6
	w.completion(e, calls)
	if len(got) != 1 {
		t.Fatal(len(got))
	}
	w.view = view{}
	e.Seq = 7
	w.completion(e, calls)
	if len(got) != 1 {
		t.Fatal("unverified reset emitted")
	}
	w.view.state.Session.Parent = &event.Parent{Session: "other"}
	w.completion(e, calls)
	if len(got) != 1 {
		t.Fatal("wrong owner emitted")
	}
	w.view.state.Session.Parent = &event.Parent{Session: "parent", Call: "different"}
	w.completion(e, calls)
	w.completion(e, calls)
	if len(got) != 2 {
		t.Fatal("catchup not emitted exactly once", len(got))
	}
	if got[1].ChildActivity.Child != "child" || got[1].ChildActivity.Machine != "remote" ||
		got[1].Seq != 0 ||
		got[1].Message != nil {
		t.Fatal(got[1])
	}
}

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
	events := []event.Event{
		{
			Seq:  1,
			Type: event.TypeSession,
			Session: &event.Session{
				ID:     w.child,
				Parent: &event.Parent{Session: parent, Call: "start"},
			},
		},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{Type: event.TypeLive, Live: &event.Live{}},
		{
			Seq:  3,
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{
					Role: llm.Assistant,
					Text: "private prose",
					ToolCalls: []llm.ToolCall{
						{ID: "same", Name: "shell", Arguments: []byte(`{"command":"echo hello"}`)},
					},
				},
			},
		},
		{Type: event.TypeChildActivity, ChildActivity: &event.ChildActivity{Child: "grandchild"}},
		{
			Seq:  4,
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.Tool, ToolCallID: "same", Text: "private output"},
				Failed:  true,
			},
		},
	}
	for _, e := range events {
		if err := w.handle(e); err != nil {
			t.Fatal(err)
		}
	}
	if len(got) != 1 {
		t.Fatal(got)
	}
	a := got[0].ChildActivity
	if a.Call != "same" || a.Tool != "shell" || a.Hint != "echo hello" || !a.Failed {
		t.Fatal(a)
	}
	if len(w.view.state.OpenCalls()) != 0 {
		t.Fatal("result not folded")
	}
}
