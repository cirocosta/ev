package session

import (
	"context"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestChildReporterLifecycle(t *testing.T) {
	sub := &Subscription{ch: make(chan event.Event, 8)}
	s := &Session{subs: map[*Subscription]struct{}{sub: {}}}
	s.state.Turn = "turn"
	ctx, cancel := context.WithCancel(context.Background())
	report := s.childReporter(ctx, "turn")
	frame := event.Event{
		Type:          event.TypeChildActivity,
		ChildActivity: &event.ChildActivity{Child: "child"},
	}
	report(frame)
	if len(sub.ch) != 1 {
		t.Fatal("missing live callback")
	}
	cancel()
	report(frame)
	s.state.Turn = "next"
	s.childReporter(context.Background(), "turn")(frame)
	if len(sub.ch) != 1 {
		t.Fatal("late callback escaped")
	}
	if s.state.LastSeq != 0 || len(s.state.Messages) != 0 {
		t.Fatal("activity persisted")
	}
}
