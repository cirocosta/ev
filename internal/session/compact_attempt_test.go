package session

import (
	"encoding/json"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func compactAttemptHost(t *testing.T) *turn {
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
	return &turn{s: s, id: id}
}

func sessionCompactAttempt() event.CompactAttempt {
	started := time.Date(2026, 10, 21, 12, 0, 0, 0, time.UTC)
	return event.CompactAttempt{
		Started:   started,
		Attempt:   1,
		Phase:     "started",
		TimeoutMS: 1000,
		Call:      event.ModelCall{Start: started},
	}
}

func TestCompactAttemptRejectsStaleHost(t *testing.T) {
	for _, active := range []bool{false, true} {
		t.Run(map[bool]string{false: "idle", true: "replacement turn"}[active], func(t *testing.T) {
			h := compactAttemptHost(t)
			s := h.s
			s.mu.Lock()
			err := s.endTurnLocked(h.id, llm.Usage{}, nil)
			if err == nil && active {
				err = s.appendLocked(
					event.Event{
						Type:      event.TypeTurnStart,
						TurnStart: &event.TurnStart{ID: event.NewID()},
					},
				)
			}
			before := s.state
			count := len(s.events)
			size := s.journal.size
			activity, progress := s.activity, s.compaction
			s.mu.Unlock()
			if err != nil {
				t.Fatal(err)
			}
			if err := h.CompactionAttempt(sessionCompactAttempt()); err == nil {
				t.Fatal("stale attempt accepted")
			}
			if err := h.Compacted(event.Compact{Summary: "stale"}, 0); err == nil {
				t.Fatal("stale summary accepted")
			}
			h.Compaction(event.CompactionProgress{Phase: "retrying", Attempt: 1})
			s.mu.Lock()
			defer s.mu.Unlock()
			if !reflect.DeepEqual(before, s.state) || len(s.events) != count ||
				s.journal.size != size || s.activity != activity || s.compaction != progress {
				t.Fatal("stale host changed state or journal")
			}
		})
	}
}

func TestCompactAttemptJournalFailurePropagates(t *testing.T) {
	for _, fault := range []string{"write", "sync"} {
		t.Run(fault, func(t *testing.T) {
			h := compactAttemptHost(t)
			s := h.s
			s.mu.Lock()
			s.journal.file = &faultFile{
				journalFile: s.journal.file,
				partial:     fault == "write",
				sync:        fault == "sync",
			}
			s.mu.Unlock()
			err := h.CompactionAttempt(sessionCompactAttempt())
			if err == nil || !strings.Contains(err.Error(), "injected") {
				t.Fatalf("failure=%v", err)
			}
			if next := h.CompactionAttempt(sessionCompactAttempt()); next == nil {
				t.Fatal("reused broken journal")
			}
		})
	}
}

func TestCompactAttemptRecoveryPreservesUnknownOutcome(t *testing.T) {
	h := compactAttemptHost(t)
	s := h.s
	a := sessionCompactAttempt()
	a.Turn = "untrusted caller identity"
	if err := h.CompactionAttempt(a); err != nil {
		t.Fatal(err)
	}
	if err := s.recoverRuntimeState(); err != nil {
		t.Fatal(err)
	}
	sub, err := s.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	defer sub.Close()
	decoder := json.NewDecoder(strings.NewReader(replayed(t, sub)))
	var state event.State
	attempts := 0
	for decoder.More() {
		var e event.Event
		if err := decoder.Decode(&e); err != nil {
			t.Fatal(err)
		}
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
		if e.Type == event.TypeCompactAttempt {
			attempts++
			want := a
			want.Turn = h.id
			if e.CompactAttempt == nil || !reflect.DeepEqual(*e.CompactAttempt, want) {
				t.Fatalf("attempt=%+v", e.CompactAttempt)
			}
		}
	}
	if attempts != 1 || state.Turn != "" || state.Ended == nil ||
		state.Ended.Status != event.Interrupted {
		t.Fatalf("attempts=%d state=%+v", attempts, state)
	}
}
