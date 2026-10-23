package session

import (
	"context"
	"errors"
	"strings"
	"sync"
	"syscall"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestRecoveryEdgesWaitsForCanceledRuntime(t *testing.T) {
	started, canceled, release := make(chan struct{}), make(chan struct{}), make(chan struct{})
	var releaseOnce sync.Once
	unblock := func() { releaseOnce.Do(func() { close(release) }) }
	h := newHarness(
		t,
		func(ctx context.Context, _ llm.Request, stream llm.Stream) (llm.Response, error) {
			stream.Text("unfinished")
			close(started)
			<-ctx.Done()
			close(canceled)
			<-release
			return llm.Response{}, ctx.Err()
		},
		say("resumed"),
	)
	t.Cleanup(unblock)
	s := h.create(event.FullAccess)
	submit(t, s, "a", event.Queue, "first")
	<-started
	s.mu.Lock()
	file := &recoverableFile{journalFile: s.journal.file, fault: "partial"}
	s.journal.file = file
	host := &turn{s: s, id: s.state.Turn}
	s.mu.Unlock()
	if err := host.Record(
		event.Message{Message: llm.Message{Role: llm.Assistant, Text: "unfinished"}},
	); !errors.Is(
		err,
		syscall.ENOSPC,
	) {
		t.Fatalf("record: %v", err)
	}
	<-canceled
	s.mu.Lock()
	file.fault = ""
	pending := string(s.journal.pending)
	s.mu.Unlock()
	next := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "next"}
	if err := s.Submit("a", next); !errors.Is(err, syscall.ENOSPC) {
		t.Fatalf("submit before quiescence: %v", err)
	}
	s.mu.Lock()
	if string(s.journal.pending) != pending {
		t.Error("early submit retried pending write")
	}
	s.mu.Unlock()
	unblock()
	s.turns.Wait()
	if err := s.Submit("a", next); err != nil {
		t.Fatal(err)
	}
	s.turns.Wait()
	var failed int
	for _, e := range s.events {
		if e.TurnEnd != nil && e.TurnEnd.Status == event.Failed &&
			strings.Contains(e.TurnEnd.Error, syscall.ENOSPC.Error()) {
			failed++
		}
	}
	if failed != 1 || countType(s, event.TypeTurnEnd) != 2 {
		t.Fatalf("failed endings = %d; want original storage failure and resumed turn", failed)
	}
	assertJournalMatches(t, s)
}

func TestRecoveryEdgesBackgroundAndUnauthorizedSendsDoNotRetry(t *testing.T) {
	h := newHarness(t, say("resumed"))
	s := h.create(event.FullAccess)
	host := diagnosticTurn(t, s)
	file := &recoverableFile{journalFile: s.journal.file, fault: "zero"}
	s.journal.file = file
	message := event.Message{Message: llm.Message{Role: llm.Assistant, Text: "saved once"}}
	if err := host.Record(message); !errors.Is(err, syscall.ENOSPC) {
		t.Fatal(err)
	}
	file.fault = ""
	seq, size := s.state.LastSeq, s.journal.size
	if err := host.Record(message); !errors.Is(err, syscall.ENOSPC) {
		t.Fatalf("background record: %v", err)
	}
	s.mu.Lock()
	s.controller = "a"
	s.mu.Unlock()
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "resume"}
	if err := s.Submit("b", input); !errors.Is(err, ErrNotController) {
		t.Fatalf("wrong controller: %v", err)
	}
	s.mu.Lock()
	s.closing = true
	s.mu.Unlock()
	if err := s.Submit("a", input); !errors.Is(err, ErrClosed) {
		t.Fatalf("closing: %v", err)
	}
	s.mu.Lock()
	s.closing = false
	if s.state.LastSeq != seq || s.journal.size != size || s.journal.pending == nil ||
		s.recovery == nil {
		t.Error("background or unauthorized send changed recovery")
	}
	s.mu.Unlock()
	if err := s.Submit("a", input); err != nil {
		t.Fatal(err)
	}
	s.turns.Wait()
	assertJournalMatches(t, s)
}

func TestRecoveryEdgesNormalEndPreservesStream(t *testing.T) {
	h := newHarness(t, say("next"))
	s := h.create(event.FullAccess)
	host := diagnosticTurn(t, s)
	host.Text("stream survives failed ending")
	file := &recoverableFile{journalFile: s.journal.file, fault: "partial"}
	s.journal.file = file
	s.mu.Lock()
	err := s.endTurnLocked(host.id, llm.Usage{}, nil)
	s.mu.Unlock()
	if !errors.Is(err, syscall.ENOSPC) {
		t.Fatalf("end: %v", err)
	}
	file.fault = ""
	submit(t, s, "a", event.Queue, "continue")
	s.turns.Wait()
	var saved int
	for _, e := range s.events {
		if e.Message != nil && e.Message.Text == "stream survives failed ending" {
			saved++
			if !e.Message.Interrupted {
				t.Error("stream not marked interrupted")
			}
		}
	}
	if saved != 1 {
		t.Fatalf("saved streamed messages = %d", saved)
	}
	assertJournalMatches(t, s)
}

func TestRecoveryEdgesConcurrentSameIDExecutesOnce(t *testing.T) {
	h := newHarness(t, say("once"))
	s := h.create(event.FullAccess)
	file := &recoverableFile{journalFile: s.journal.file, fault: "full"}
	s.journal.file = file
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "once"}
	if err := s.Submit("a", input); !errors.Is(err, syscall.ENOSPC) {
		t.Fatal(err)
	}
	file.fault = ""
	const clients = 12
	start := make(chan struct{})
	results := make(chan error, clients)
	for range clients {
		go func() { <-start; results <- s.Submit("a", input) }()
	}
	close(start)
	for range clients {
		if err := <-results; err != nil {
			t.Error(err)
		}
	}
	s.turns.Wait()
	var delivered int
	for _, e := range s.events {
		if e.Message != nil && e.Message.Input == input.ID {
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
	assertJournalMatches(t, s)
}

func TestRecoveryEdgesReplayExcludesPendingUntilSingleLivePublication(t *testing.T) {
	for _, fault := range []string{"partial", "full", "sync"} {
		t.Run(fault, func(t *testing.T) {
			h := newHarness(t, say("recovered"))
			s := h.create(event.FullAccess)
			committed := s.state.LastSeq
			file := &recoverableFile{journalFile: s.journal.file, fault: fault}
			s.journal.file = file
			input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "hello"}
			if err := s.Submit("a", input); !errors.Is(err, syscall.ENOSPC) {
				t.Fatal(err)
			}
			missing := s.state.LastSeq
			if missing != committed+1 {
				t.Fatalf("pending sequence=%d committed=%d", missing, committed)
			}
			sub, err := s.Subscribe(0, "")
			if err != nil {
				t.Fatal(err)
			}
			defer sub.Close()
			if len(sub.Replay) != int(committed) {
				t.Fatalf("replay length=%d want %d", len(sub.Replay), committed)
			}
			if _, err := s.Subscribe(missing, ""); !errors.Is(err, ErrCursor) {
				t.Fatalf("pending cursor: %v", err)
			}
			file.fault = ""
			if err := s.Submit("a", input); err != nil {
				t.Fatal(err)
			}
			s.turns.Wait()
			sub.Close()
			var copies int
			for e := range sub.C {
				if e.Seq == missing {
					copies++
					if e.Type != event.TypeInput || e.Input.ID != input.ID {
						t.Errorf("recovered event=%+v", e)
					}
				}
			}
			if copies != 1 {
				t.Fatalf("live copies of missing sequence=%d", copies)
			}
			assertJournalMatches(t, s)
		})
	}
}
