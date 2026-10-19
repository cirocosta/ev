package session

import (
	"errors"
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestDiscardPendingInputs(t *testing.T) {
	for _, mode := range []string{event.Queue, event.Steer} {
		t.Run(mode, func(t *testing.T) {
			started, release := make(chan struct{}), make(chan struct{})
			h := newHarness(t, hold("working", started, release), say("done"))
			s := h.create(event.FullAccess)
			sub := subscribe(t, s)
			delivered := submit(t, s, "a", event.Queue, "first")
			<-started
			first := submit(t, s, "a", mode, "keep first")
			removed := submit(t, s, "a", mode, "remove")
			last := submit(t, s, "a", mode, "keep last")
			if err := s.Discard("b", removed); !errors.Is(err, ErrNotController) {
				t.Fatalf("unauthorized = %v", err)
			}
			for _, id := range []string{"", "BAD", event.NewID()} {
				if err := s.Discard("a", id); err == nil {
					t.Fatalf("accepted invalid or unknown id %q", id)
				}
			}
			if err := s.Discard("a", removed); err != nil {
				t.Fatal(err)
			}
			discarded := await(t, sub, event.TypeDiscard)
			if discarded.Discard.Input != removed || discarded.Discard.Reason != "removed by user" {
				t.Fatalf("discard = %+v", discarded)
			}
			s.mu.Lock()
			seq := s.state.LastSeq
			queue := s.state.Queue()
			ids := []string{}
			for _, input := range queue {
				ids = append(ids, input.ID)
			}
			turn := s.state.Turn
			s.mu.Unlock()
			if !slices.Equal(ids, []string{first, last}) {
				t.Fatalf("queue = %v", ids)
			}
			for _, id := range []string{removed, delivered} {
				if err := s.Discard("a", id); err != nil {
					t.Fatal(err)
				}
			}
			s.mu.Lock()
			if s.state.LastSeq != seq || s.state.Turn != turn {
				t.Error("no-op changed the log or running turn")
			}
			var replay event.State
			for _, e := range s.events {
				if err := replay.Apply(e); err != nil {
					t.Fatal(err)
				}
			}
			if !slices.EqualFunc(
				replay.Queue(),
				queue,
				func(a, b event.Input) bool { return a.ID == b.ID },
			) {
				t.Error("replay lost the removal")
			}
			s.mu.Unlock()
			close(release)
			end := await(t, sub, event.TypeTurnEnd)
			if end.TurnEnd.Status != event.Done {
				t.Fatalf("turn was interrupted: %+v", end.TurnEnd)
			}
		})
	}
}
