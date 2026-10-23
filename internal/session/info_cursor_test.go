package session

import (
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/shell"
)

func TestInfoCursorsMatchAcceptedEventLog(t *testing.T) {
	id := "11111111111111111111111111111111"
	base := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	events := []event.Event{{
		Seq: 1, Time: base, Type: event.TypeSession,
		Session: &event.Session{ID: id, Cwd: "/tmp"},
	}}
	var state event.State
	if err := state.Apply(events[0]); err != nil {
		t.Fatal(err)
	}
	checkInfoCursors(t, "session", events, state)

	appendAccepted := func(e event.Event) {
		t.Helper()
		e.Seq = state.LastSeq + 1
		if err := state.Apply(e); err != nil {
			t.Fatalf("apply %s: %v", e.Type, err)
		}
		events = append(events, e)
		checkInfoCursors(t, e.Type, events, state)
	}

	input := event.Input{ID: "input-one", Text: "first", Mode: event.Queue}
	appendAccepted(event.Event{Time: base.Add(time.Second), Type: event.TypeInput, Input: &input})
	firstObservation := event.Observation{
		Companion: event.CompanionID(id), Exchange: "first", Through: 2,
		Label: event.Label{Title: "first", State: event.LabelWorking},
	}
	appendAccepted(event.Event{
		Time: base.Add(2 * time.Second), Type: event.TypeObservation,
		Observation: &firstObservation,
	})

	// rejected events do not advance either cursor or the accepted event log.
	rejected := event.Event{
		Seq: state.LastSeq + 1, Time: base.Add(3 * time.Second),
		Type: event.TypeMeta, Meta: &event.MetaChange{},
	}
	if err := state.Apply(rejected); err == nil {
		t.Fatal("accepted empty metadata change")
	}
	checkInfoCursors(t, "rejected meta", events, state)

	appendAccepted(event.Event{
		Time: base.Add(4 * time.Second), Type: "future.thing",
	})
	second := event.Input{ID: "input-two", Text: "second", Mode: event.Queue}
	appendAccepted(event.Event{
		Time: base.Add(-time.Hour), Type: event.TypeInput, Input: &second,
	})
	secondObservation := event.Observation{
		Companion: event.CompanionID(id), Exchange: "second", Base: 2, Through: 5,
		Label: event.Label{Title: "second", State: event.LabelDone},
	}
	appendAccepted(event.Event{
		Time: base.Add(5 * time.Second), Type: event.TypeObservation,
		Observation: &secondObservation,
	})
	title := "renamed"
	appendAccepted(event.Event{
		Time: base.Add(6 * time.Second), Type: event.TypeMeta,
		Meta: &event.MetaChange{Title: &title},
	})

	// a rejected event after accepted meta/observation events also leaves the
	// cursors at the last accepted event. The clock may move backwards, so the
	// latest operational event is selected by log order, not maximum time.
	rejected = event.Event{
		Seq: state.LastSeq + 1, Time: base.Add(7 * time.Second),
		Type: event.TypeMeta, Meta: &event.MetaChange{},
	}
	if err := state.Apply(rejected); err == nil {
		t.Fatal("accepted empty metadata change")
	}
	checkInfoCursors(t, "rejected trailing meta", events, state)

	// a duplicate input is a rejected source event and must not move either
	// cursor or the accepted event log.
	duplicate := event.Input{ID: input.ID, Text: "duplicate", Mode: event.Queue}
	if err := state.Apply(event.Event{
		Seq: state.LastSeq + 1, Time: base.Add(8 * time.Second),
		Type: event.TypeInput, Input: &duplicate,
	}); err == nil {
		t.Fatal("accepted duplicate input")
	}
	checkInfoCursors(t, "rejected source input", events, state)

	var replay event.State
	var replayed []event.Event
	for _, e := range events {
		if err := replay.Apply(e); err != nil {
			t.Fatalf("replay event %d (%s): %v", e.Seq, e.Type, err)
		}
		replayed = append(replayed, e)
		checkInfoCursors(t, "replay "+e.Type, replayed, replay)
	}
}

func checkInfoCursors(t *testing.T, name string, events []event.Event, folded event.State) {
	t.Helper()
	s := &Session{state: folded, events: events, shells: shell.New(nil)}
	defer s.shells.Close()
	info := s.Info()
	wantSource, wantUpdated := referenceInfoCursors(events)
	if info.SourceSeq != wantSource || !info.Updated.Equal(wantUpdated) {
		t.Fatalf("%s: source=%d updated=%s, want source=%d updated=%s",
			name, info.SourceSeq, info.Updated, wantSource, wantUpdated)
	}
}

// referenceInfoCursors records the original event-log scan semantics.
func referenceInfoCursors(events []event.Event) (uint64, time.Time) {
	var source uint64
	for i := len(events) - 1; i >= 0; i-- {
		if event.ObservationSource(events[i]) {
			source = events[i].Seq
			break
		}
	}
	var last time.Time
	for i := len(events) - 1; i >= 0; i-- {
		if events[i].Type != event.TypeMeta && events[i].Type != event.TypeObservation {
			last = events[i].Time
			break
		}
	}
	return source, last
}
