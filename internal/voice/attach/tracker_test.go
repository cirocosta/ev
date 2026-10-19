package attach

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/voice"
)

// feed applies events with consecutive sequence numbers after a session
// event and a live frame, and returns every update.
func feed(t *testing.T, tr *tracker, events ...event.Event) []Update {
	t.Helper()
	all := append([]event.Event{
		{Type: event.TypeSession, Session: &event.Session{ID: "s"}},
		{Type: event.TypeLive, Live: &event.Live{}},
	}, events...)
	var out []Update
	seq := uint64(0)
	for _, e := range all {
		if e.Type != event.TypeLive {
			seq++
			e.Seq = seq
		}
		updates, err := tr.apply(e)
		if err != nil {
			t.Fatal(err)
		}
		out = append(out, updates...)
	}
	return out
}

func statuses(updates []Update) string {
	var parts []string
	for _, u := range updates {
		parts = append(parts, u.ID+":"+u.Status)
	}
	return strings.Join(parts, " ")
}

func TestTrackerReportsAFailedRequest(t *testing.T) {
	tr := newTracker()
	tr.track(request{id: "d1", revision: 1, input: "i1"})
	updates := feed(
		t,
		tr,
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: "i1", Mode: event.Steer, Text: "x"},
		},
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "t1"}},
		event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "x"}, Input: "i1",
		}},
		event.Event{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{
			ID: "t1", Status: event.Failed, Error: "model down",
		}},
	)
	if got := statuses(updates); got != "d1:accepted d1:running d1:failed" {
		t.Fatalf("statuses = %s", got)
	}
	last := updates[len(updates)-1]
	if !last.Final || !strings.Contains(last.Text, "model down") || last.Revision != 1 {
		t.Fatalf("final = %+v", last)
	}
}

func TestTrackerTellsTheVoiceOfTypedWorkAndDrops(t *testing.T) {
	tr := newTracker()
	tr.track(request{id: "d2", input: "i2"})
	updates := feed(
		t,
		tr,
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: "typed", Mode: event.Queue, Text: "x"},
		},
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "t1"}},
		event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "x"}, Input: "typed",
		}},
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: "i2", Mode: event.Queue, Text: "y"},
		},
		event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.Assistant, Text: "typed answer"},
		}},
		event.Event{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{ID: "t1", Status: event.Done}},
		event.Event{
			Type:    event.TypeDiscard,
			Discard: &event.Discard{Input: "i2", Reason: "closed"},
		},
	)
	var typed *voice.Update
	for _, u := range updates {
		if u.ID == "" && u.Final {
			typed = &u.Update
		}
	}
	if typed == nil || typed.Text != "typed answer" {
		t.Fatalf("typed result = %+v", typed)
	}
	if got := statuses(updates); !strings.HasSuffix(got, "d2:failed") {
		t.Fatalf("statuses = %s", got)
	}
}
