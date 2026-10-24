package session

import (
	"context"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestPromptReplayPreservesLoadedContext(t *testing.T) {
	h := newHarness(t, say("done"))
	path := filepath.Join(h.dir, "AGENTS.md")
	if err := os.WriteFile(path, []byte("original repository rules"), 0o600); err != nil {
		t.Fatal(err)
	}
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "test", event.Queue, "hello")
	captured := await(t, sub, event.TypePrompt).Prompt
	await(t, sub, event.TypeTurnEnd)
	request := h.model.request(0)
	if captured.Instructions != request.Instructions ||
		!reflect.DeepEqual(captured.Tools, request.Tools) {
		t.Fatal("recorded prompt differs from the outgoing request")
	}
	if !strings.Contains(captured.Instructions, "original repository rules") {
		t.Fatal("repository instructions missing from prompt")
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("changed after session creation"), 0o600); err != nil {
		t.Fatal(err)
	}
	deps := *h.manager.deps
	deps.Annotations = true
	manager, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	loaded, err := manager.Get(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	loaded.mu.Lock()
	info := loaded.state.Session
	loaded.mu.Unlock()
	if got := info.InstructionSources[len(info.InstructionSources)-1]; got.Path != path ||
		got.Text != "original repository rules" {
		t.Fatalf("replayed source changed: %+v", got)
	}
	replay := subscribe(t, loaded)
	if got := await(t, replay, event.TypePrompt).Prompt; !reflect.DeepEqual(got, captured) {
		t.Fatal("historical prompt reconstructed using new files or ev settings")
	}
}

func TestPromptSyncFailurePreventsDispatch(t *testing.T) {
	h := newHarness(t, say("must not run"))
	s := h.create(event.FullAccess)
	_ = diagnosticTurn(t, s)
	s.journal.file = &faultFile{journalFile: s.journal.file, sync: true}
	_, err := s.loop(context.Background())
	if err == nil || !strings.Contains(err.Error(), "injected sync failure") {
		t.Fatalf("prompt capture did not propagate sync failure: %v", err)
	}
	if len(h.model.requests) != 0 {
		t.Fatal("provider called before prompt was durable")
	}
}

func TestPromptDeduplicatesOnlyWithinActiveTurn(t *testing.T) {
	h := compactAttemptHost(t)
	s := h.s
	p := agent.PromptCapture{Prompt: event.Prompt{Scope: "system", Instructions: "frozen"}}
	capture := s.capturePrompt(h.id, s.state.Session.Settings)
	if err := capture(p); err != nil {
		t.Fatal(err)
	}
	seq := s.state.LastSeq
	if err := capture(p); err != nil {
		t.Fatal(err)
	}
	if s.state.LastSeq != seq {
		t.Fatal("duplicate prompt appended")
	}
	p.Instructions = "changed tools or instructions"
	if err := capture(p); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	err := s.endTurnLocked(h.id, llm.Usage{}, nil)
	id := event.NewID()
	if err == nil {
		err = s.appendLocked(
			event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: id}},
		)
	}
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	seq = s.state.LastSeq
	if err := s.capturePrompt(id, s.state.Session.Settings)(p); err != nil {
		t.Fatal(err)
	}
	if s.state.LastSeq != seq+1 {
		t.Fatal("first prompt in new turn not recorded")
	}
	if err := capture(p); err == nil {
		t.Fatal("stale capture accepted")
	}
}
