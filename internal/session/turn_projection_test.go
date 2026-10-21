package session

import (
	"context"
	"encoding/json"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

type projectionRuntime struct {
	turns   chan agent.Turn
	release chan struct{}
}

func (r projectionRuntime) Run(ctx context.Context, turn agent.Turn) (llm.Usage, error) {
	select {
	case r.turns <- turn:
	case <-ctx.Done():
		return llm.Usage{}, ctx.Err()
	}
	select {
	case <-r.release:
		return llm.Usage{}, nil
	case <-ctx.Done():
		return llm.Usage{}, ctx.Err()
	}
}

func awaitProjectionTurn(t *testing.T, turns <-chan agent.Turn) agent.Turn {
	t.Helper()
	select {
	case turn := <-turns:
		return turn
	case <-time.After(5 * time.Second):
		t.Fatal("runtime never started")
		return agent.Turn{}
	}
}

func projectionCheckpoint(t *testing.T, host agent.Host, cipher string) {
	t.Helper()
	err := host.Compacted(event.Compact{Replay: &llm.Replay{
		Provider: "codex",
		Model:    "modelA",
		Items: []json.RawMessage{
			json.RawMessage(`{"type":"compaction","encrypted_content":"` + cipher + `"}`),
		},
	}}, 0)
	if err != nil {
		t.Fatal(err)
	}
}

func requireProjectionCheckpoint(t *testing.T, host agent.Host, cipher string) {
	t.Helper()
	got := host.Conversation()
	want := `{"type":"compaction","encrypted_content":"` + cipher + `"}`
	if len(got) != 1 || got[0].Replay == nil || string(got[0].Replay.Items[0]) != want {
		t.Fatalf("running runtime lost %s checkpoint: %+v", cipher, got)
	}
}

func TestConfigureKeepsRunningCompactionProjection(t *testing.T) {
	for _, change := range []event.Change{{Model: "modelB"}, {Provider: "claude", Model: "modelB"}} {
		t.Run(change.Provider+change.Model, func(t *testing.T) {
			checkConfiguredProjection(t, change)
		})
	}
}

func checkConfiguredProjection(t *testing.T, change event.Change) {
	t.Helper()
	h := newHarness(t)
	runtime := projectionRuntime{turns: make(chan agent.Turn), release: make(chan struct{})}
	h.manager.deps.Runtime = func(event.Settings) (agent.Runtime, error) { return runtime, nil }
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	s.Claim("a")
	if err := s.Configure("a", event.Change{Model: "modelA"}); err != nil {
		t.Fatal(err)
	}
	submit(t, s, "a", event.Queue, "original")
	first := awaitProjectionTurn(t, runtime.turns)
	projectionCheckpoint(t, first.Host, "initial")
	requireProjectionCheckpoint(t, first.Host, "initial")
	if err := s.Configure("a", change); err != nil {
		t.Fatal(err)
	}
	requireProjectionCheckpoint(t, first.Host, "initial")
	projectionCheckpoint(t, first.Host, "forced")
	requireProjectionCheckpoint(t, first.Host, "forced")
	runtime.release <- struct{}{}
	await(t, sub, event.TypeTurnEnd)
	submit(t, s, "a", event.Queue, "next")
	second := awaitProjectionTurn(t, runtime.turns)
	got := second.Host.Conversation()
	if len(got) != 2 || got[0].Text != "original" || got[1].Text != "next" {
		t.Fatalf("next runtime did not receive originals: %+v", got)
	}
	runtime.release <- struct{}{}
	await(t, sub, event.TypeTurnEnd)
}
