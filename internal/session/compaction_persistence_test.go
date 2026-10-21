package session

import (
	"context"
	"encoding/json"
	"errors"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
)

func diagnosticTurn(t *testing.T, s *Session) *turn {
	t.Helper()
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

func nativeAttemptRecords(s *Session) []event.CompactAttempt {
	var attempts []event.CompactAttempt
	for _, e := range s.events {
		if e.CompactAttempt != nil {
			attempts = append(attempts, *e.CompactAttempt)
		}
	}
	return attempts
}

func TestNativeCompactionFailureDiagnosticsReload(t *testing.T) {
	for _, cause := range []error{errors.Join(agent.ErrCompaction, errors.New("invalid native response")), context.DeadlineExceeded, context.Canceled} {
		t.Run(cause.Error(), func(t *testing.T) {
			h := newHarness(t)
			s := h.create(event.FullAccess)
			host := diagnosticTurn(t, s)
			a := sessionCompactAttempt()
			a.Turn, a.Implementation = host.id, "native"
			if err := host.CompactionAttempt(a); err != nil {
				t.Fatal(err)
			}
			want := []event.CompactAttempt{a}
			a.Phase, a.Error = "finished", cause.Error()
			a.Call.DurationMS, a.Call.Usage.InputTokens = 3, 42
			if err := host.CompactionAttempt(a); err != nil {
				t.Fatal(err)
			}
			want = append(want, a)
			s.mu.Lock()
			err := s.endTurnLocked(host.id, llm.Usage{InputTokens: 42}, cause)
			s.mu.Unlock()
			if err != nil {
				t.Fatal(err)
			}
			s = h.reload(s)
			if got := nativeAttemptRecords(s); !reflect.DeepEqual(got, want) {
				t.Fatalf("reloaded diagnostics = %+v; want %+v", got, want)
			}
		})
	}
}

func TestNativeCompactionDiagnosticsAndMemoryReload(t *testing.T) {
	h, store := newMemoryHarness(t)
	if _, err := store.Add(
		memory.Draft{Level: event.LevelMachine, Text: "The disk is small."},
		event.FactSource{},
		false,
	); err != nil {
		t.Fatal(err)
	}
	s := h.create(event.FullAccess)
	host := diagnosticTurn(t, s)
	for _, text := range []string{"first", "second", "tail"} {
		if err := host.Record(
			event.Message{Message: llm.Message{Role: llm.User, Text: text}},
		); err != nil {
			t.Fatal(err)
		}
	}
	a := sessionCompactAttempt()
	a.Implementation = "native"
	if err := host.CompactionAttempt(a); err != nil {
		t.Fatal(err)
	}
	a.Phase = "finished"
	if err := host.CompactionAttempt(a); err != nil {
		t.Fatal(err)
	}
	var compact event.Compact
	if err := json.Unmarshal(
		[]byte(
			`{"replay":{"provider":"codex","model":"fake","items":[{"type":"compaction","encrypted_content":"cipher"}]}}`,
		),
		&compact,
	); err != nil {
		t.Fatal(err)
	}
	if err := host.Compacted(compact, 1); err != nil {
		t.Fatal(err)
	}
	if s.state.Compact.Start != 2 {
		t.Fatalf("compact = %+v", s.state.Compact)
	}
	if got := memoryMessages(s.state.Conversation()); len(got) != 1 ||
		!strings.Contains(got[0], "The disk is small.") {
		t.Fatalf("memory = %q", got)
	}
	s.mu.Lock()
	err := s.endTurnLocked(host.id, llm.Usage{}, nil)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	s = h.reload(s)
	attempts := nativeAttemptRecords(s)
	if s.state.Compact.Replay == nil || len(attempts) != 2 ||
		attempts[1].Implementation != "native" || attempts[1].Phase != "finished" {
		t.Fatal("reload lost native checkpoint or attempt diagnostics")
	}
	s.mu.Lock()
	err = s.appendLocked(
		event.Event{Type: event.TypeSettings, Settings: &event.Change{Provider: "claude"}},
	)
	messages := s.state.Conversation()
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	if messages[0].Text != "first" || messages[1].Text != "second" || messages[2].Text != "tail" {
		t.Fatalf("original history = %+v", messages)
	}
}
