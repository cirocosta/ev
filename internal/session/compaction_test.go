package session

import (
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func pausedCompaction(t *testing.T) (*Session, string) {
	t.Helper()
	s := newHarness(t).create(event.FullAccess)
	id := event.NewID()
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.appendLocked(
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: id}},
	); err != nil {
		t.Fatal(err)
	}
	if err := s.appendLocked(
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: event.NewID(), Mode: event.Steer, Text: "pending steering"},
		},
	); err != nil {
		t.Fatal(err)
	}
	if err := s.endTurnLocked(id, llm.Usage{}, agent.ErrCompaction); err != nil {
		t.Fatal(err)
	}
	return s, id
}

func TestCompactionPauseGatesAutomaticTurnsAndRestart(t *testing.T) {
	s, id := pausedCompaction(t)
	s.mu.Lock()
	s.startTurnLocked()
	turn := s.state.Turn
	s.mu.Unlock()
	if turn != "" {
		t.Fatal("queued steering automatically resumed failed compaction")
	}
	if err := s.recoverRuntimeState(); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Paused != id || len(s.state.Queue()) != 1 {
		t.Fatalf("pause=%q queue=%v", s.state.Paused, s.state.Queue())
	}
}

func TestCompactionResumeIsAtomicAndIdempotent(t *testing.T) {
	s, id := pausedCompaction(t)
	stale := event.NewID()
	if err := s.Submit("", event.Input{ID: stale, Resume: stale, Mode: event.Steer}); err == nil {
		t.Fatal("accepted stale recovery")
	}
	s.mu.Lock()
	if s.state.Paused != id || s.state.Seen(stale) {
		t.Fatal("stale recovery mutated pause")
	}
	// keep accepted input queued so this test checks acceptance, not a provider.
	s.saving = true
	s.mu.Unlock()
	in := event.Input{
		ID:     id,
		Resume: id,
		Mode:   event.Steer,
		Text:   "must not replay the original prompt",
	}
	if err := s.Submit("", in); err != nil {
		t.Fatal(err)
	}
	if err := s.Submit("different-client", in); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	q := s.state.Queue()
	if s.state.Paused != "" || len(q) != 2 || q[1].Text != "Continue from where you stopped." {
		t.Fatalf("pause=%q queue=%+v", s.state.Paused, q)
	}
}

func TestCompactionProgressRestoresLiveAndClears(t *testing.T) {
	s := newHarness(t).create(event.FullAccess)
	h := &turn{s: s}
	progress := event.CompactionProgress{Attempt: 2, Phase: "retrying", Error: "temporary"}
	h.Compaction(progress)
	sub, err := s.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	defer sub.Close()
	if p := sub.Live.Status.Compaction; p == nil || p.Attempt != 2 || p.Error != "temporary" {
		t.Fatalf("live=%+v", sub.Live)
	}
	h.Activity("thinking")
	next, err := s.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	defer next.Close()
	if next.Live.Status.Compaction != nil {
		t.Fatal("compaction survived activity change")
	}
}

func TestCompactionChildArrivalDoesNotResume(t *testing.T) {
	s, id := pausedCompaction(t)
	s.mu.Lock()
	child := event.ChildID(s.state.Session.ID, "call")
	err := s.appendLocked(
		event.Event{
			Type: event.TypeDelegation,
			Delegation: &event.Delegation{
				Action:      "start",
				Child:       child,
				Call:        "call",
				Task:        "work",
				Permissions: event.Ask,
				Status:      "starting",
			},
		},
	)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	if err := (&delegator{s: s}).update(child, "done", "", "child result"); err != nil {
		t.Fatal(err)
	}
	if err := s.recoverRuntimeState(); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	d := s.state.Delegation(child)
	if s.state.Paused != id || s.state.Turn != "" || d.Delivered || d.Text != "child result" {
		t.Fatalf("pause=%q turn=%q child=%+v", s.state.Paused, s.state.Turn, d)
	}
}

func TestOldIdempotentResumeDoesNotClearNewPause(t *testing.T) {
	s, id := pausedCompaction(t)
	s.mu.Lock()
	s.saving = true
	s.mu.Unlock()
	in := event.Input{ID: id, Resume: id, Mode: event.Steer}
	if err := s.Submit("", in); err != nil {
		t.Fatal(err)
	}
	newer := event.NewID()
	s.mu.Lock()
	err := s.appendLocked(
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: newer}},
	)
	if err == nil {
		err = s.endTurnLocked(newer, llm.Usage{}, agent.ErrCompaction)
	}
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	if err := s.Submit("lost-controller", in); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Paused != newer || len(s.state.Queue()) != 2 {
		t.Fatalf("pause=%q queue=%v", s.state.Paused, s.state.Queue())
	}
}
