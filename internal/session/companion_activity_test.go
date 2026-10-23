package session

import (
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestObservationDoesNotExtendRecoveryActivity(t *testing.T) {
	before := time.Now().Add(-3 * time.Hour)
	tracker := newTracker(before.Add(2 * time.Hour))
	tracker.add(event.Event{
		Type: event.TypeTurnStart, Time: before,
		TurnStart: &event.TurnStart{ID: "turn"},
	})
	last := before.Add(time.Minute)
	tracker.add(event.Event{
		Type: event.TypeMessage, Time: last,
		Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "work"}},
	})
	tracker.add(event.Event{Type: event.TypeObservation, Time: before.Add(time.Hour)})
	tracker.add(event.Event{
		Type: event.TypeTurnEnd, Time: before.Add(2 * time.Hour),
		TurnEnd: &event.TurnEnd{ID: "turn", Status: event.Interrupted},
	})
	if len(tracker.spans) != 1 || !tracker.spans[0].End.Equal(last) {
		t.Fatalf("observation extended the recovered turn: %+v", tracker.spans)
	}
}
