package session

import (
	"encoding/json"
	"errors"
	"syscall"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestRecoveryLifecyclePendingInputRequiresCurrentController(t *testing.T) {
	h := newHarness(t, say("once"))
	s := h.create(event.FullAccess)
	s.Claim("a")
	file := &recoverableFile{journalFile: s.journal.file, fault: "zero"}
	s.journal.file = file
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "once"}
	if err := s.Submit("a", input); !errors.Is(err, syscall.ENOSPC) {
		t.Fatalf("initial submit: %v", err)
	}
	s.Claim("b")
	pending := string(s.journal.pending)
	if err := s.Submit("a", input); !errors.Is(err, ErrNotController) {
		t.Errorf("former controller pending retry: %v; want not controller", err)
	}
	if string(s.journal.pending) != pending {
		t.Fatal("unauthorized retry changed pending input")
	}
	file.fault = ""
	if err := s.Submit("a", input); !errors.Is(err, ErrNotController) {
		t.Errorf("former controller retry after disk restored: %v", err)
	}
	if err := s.Submit("b", input); err != nil {
		t.Fatal(err)
	}
	s.turns.Wait()
	if err := s.Submit("b", input); err != nil {
		t.Fatal(err)
	}
	// an already accepted input remains a successful no-op after controller loss.
	if err := s.Submit("a", input); err != nil {
		t.Fatalf("accepted input lost-controller retry: %v", err)
	}
	assertLifecycleInputOnce(t, h, s, input.ID)
	assertJournalMatches(t, s)
}

func assertLifecycleInputOnce(t *testing.T, h *harness, s *Session, id string) {
	t.Helper()
	var delivered int
	for _, e := range s.events {
		if e.Message != nil && e.Message.Input == id {
			delivered++
		}
	}
	h.model.mu.Lock()
	requests := len(h.model.requests)
	h.model.mu.Unlock()
	if delivered != 1 || requests != 1 || countType(s, event.TypeInput) != 1 ||
		countType(s, event.TypeTurnEnd) != 1 {
		t.Fatalf(
			"deliveries=%d requests=%d inputs=%d endings=%d",
			delivered,
			requests,
			countType(s, event.TypeInput),
			countType(s, event.TypeTurnEnd),
		)
	}
}

// lifecycleFaultFile selects a durable lifecycle boundary before delegating to
// the same recoverable disk fault used by the other journal tests.
type lifecycleFaultFile struct {
	*recoverableFile
	target string
}

func (f *lifecycleFaultFile) Write(data []byte) (int, error) {
	var e event.Event
	if err := json.Unmarshal(data, &e); err != nil {
		return 0, err
	}
	if e.Type == f.target {
		f.fault = "zero"
	}
	return f.recoverableFile.Write(data)
}

func TestRecoveryLifecycleCloseAsideRepairsJournal(t *testing.T) {
	for _, stage := range []string{"aside close intent", "answer after close intent", "close"} {
		t.Run(stage, func(t *testing.T) {
			dir, id := t.TempDir(), event.NewID()
			events := closingAsideLog(id)
			writeEvents(t, dir, id, events[:len(events)-1])
			m, err := NewManager(Deps{Dir: dir})
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = m.Shutdown() }()
			s, err := m.Get(id)
			if err != nil {
				t.Fatal(err)
			}
			s.Claim("a")
			var host *turn
			if stage == "answer after close intent" {
				host = diagnosticTurn(t, s)
			}
			file := &recoverableFile{journalFile: s.journal.file}
			if host != nil {
				if err := s.CloseAside("a"); err != nil {
					t.Fatal(err)
				}
				file.fault = "zero"
				s.journal.file = file
				err = host.Record(
					event.Message{Message: llm.Message{Role: llm.Assistant, Text: "final answer"}},
				)
			} else {
				target := event.TypeAsideClose
				if stage == "close" {
					target = event.TypeClose
				}
				s.journal.file = &lifecycleFaultFile{recoverableFile: file, target: target}
				err = s.CloseAside("a")
			}
			if !errors.Is(err, syscall.ENOSPC) {
				t.Fatalf("fault: %v", err)
			}
			file.fault = ""
			// remove boundary selection so the repaired write can succeed.
			s.journal.file = file
			if err := s.Submit(
				"a",
				event.Input{ID: event.NewID(), Mode: event.Queue, Text: "late"},
			); !errors.Is(
				err,
				ErrClosed,
			) {
				t.Fatalf("submit during aside recovery: %v", err)
			}
			if s.journal.pending == nil {
				t.Fatal("submit repaired a closing aside")
			}
			if err := s.CloseAside("a"); err != nil {
				t.Fatalf("close retry: %v", err)
			}
			if err := s.CloseAside("a"); err != nil {
				t.Fatalf("completed close retry: %v", err)
			}
			info := s.Info()
			if info.Archive == nil || !info.Archive.Complete || !s.state.Closed ||
				s.state.Turn != "" ||
				s.recovery != nil ||
				s.journal.pending != nil {
				t.Fatalf("incomplete recovered close: %+v", info)
			}
			if countType(s, event.TypeAsideClose) != 1 || countType(s, event.TypeClose) != 1 {
				t.Fatal("close retry duplicated lifecycle events")
			}
			if host != nil {
				var answers int
				for _, e := range s.events {
					if e.Message != nil && e.Message.Text == "final answer" {
						answers++
					}
				}
				if answers != 1 {
					t.Fatalf("recovered answers=%d", answers)
				}
			}
			if err := s.Submit(
				"a",
				event.Input{ID: event.NewID(), Mode: event.Queue, Text: "late"},
			); !errors.Is(
				err,
				ErrClosed,
			) {
				t.Fatalf("submit after close: %v", err)
			}
			assertJournalMatches(t, s)
		})
	}
}

func TestRecoveryLifecycleTurnBoundaries(t *testing.T) {
	for _, target := range []string{event.TypeTurnStart, event.TypeMessage, event.TypeTurnEnd} {
		t.Run(target, func(t *testing.T) {
			h := newHarness(t, say("answer"), say("next answer"))
			s := h.create(event.FullAccess)
			file := &recoverableFile{journalFile: s.journal.file}
			s.journal.file = &lifecycleFaultFile{recoverableFile: file, target: target}
			input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "first"}
			// the input itself is accepted before any of these writes fail.
			if err := s.Submit("a", input); err != nil {
				t.Fatal(err)
			}
			s.turns.Wait()
			if s.recovery == nil || s.journal.pending == nil {
				t.Fatal("lifecycle fault did not leave recoverable work")
			}
			pending := s.events[len(s.events)-1]
			if pending.Type != target {
				t.Fatalf("pending event=%s; want %s", pending.Type, target)
			}
			file.fault = ""
			s.journal.file = file
			if err := s.Submit("a", input); err != nil {
				t.Fatalf("same-ID recovery: %v", err)
			}
			s.turns.Wait()
			if s.recovery != nil || s.journal.pending != nil || s.Info().Status != StatusIdle {
				t.Fatal("turn boundary recovery stayed stuck")
			}
			var deliveries, recovered int
			for _, e := range s.events {
				if e.Seq == pending.Seq && e.Type == target {
					recovered++
				}
				if e.Message != nil && e.Message.Input == input.ID {
					deliveries++
				}
			}
			if recovered != 1 || deliveries != 1 || countType(s, event.TypeInput) != 1 {
				t.Fatalf(
					"recovered boundaries=%d deliveries=%d inputs=%d",
					recovered,
					deliveries,
					countType(s, event.TypeInput),
				)
			}
			submit(t, s, "a", event.Queue, "next")
			s.turns.Wait()
			if s.Info().Status != StatusIdle {
				t.Fatal("next input failed to finish")
			}
			assertJournalMatches(t, s)
		})
	}
}
