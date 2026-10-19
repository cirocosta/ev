package session

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
)

const testProject = "github.com/c/ev"

// newMemoryHarness is newHarness with memory, in a checkout of
// testProject.
func newMemoryHarness(t *testing.T, steps ...step) (*harness, *memory.Store) {
	t.Helper()
	store, err := memory.Open(filepath.Join(t.TempDir(), "memory"), "mac")
	if err != nil {
		t.Fatal(err)
	}
	model := &fake{steps: steps}
	manager, err := NewManager(Deps{
		Dir:      filepath.Join(t.TempDir(), "sessions"),
		Provider: func(event.Settings) (llm.Provider, error) { return model, nil },
		Window:   func(string) int { return 100000 },
		Memory:   store,
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	dir := t.TempDir()
	config := "[remote \"origin\"]\n\turl = git@github.com:c/ev.git\n"
	if err := os.MkdirAll(filepath.Join(dir, ".git"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(dir, ".git", "config"),
		[]byte(config),
		0o644,
	); err != nil {
		t.Fatal(err)
	}
	return &harness{t: t, manager: manager, model: model, dir: dir}, store
}

// remember is a memory call with its own call id.
func remember(id, args string) step {
	return func(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
		return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{
			ID: id, Name: "memory", Arguments: json.RawMessage(args),
		}}}}, nil
	}
}

func memoryMessages(messages []llm.Message) []string {
	var out []string
	for _, m := range messages {
		if m.Role == llm.User && event.IsMemory(m.Text) {
			out = append(out, m.Text)
		}
	}
	return out
}

// TestMemoryFlowsBetweenSessions has a session remember a project fact
// and a session fact; the model is not told again of what it wrote, and
// a later session in the same project starts with the project fact,
// before the user's message, but not the other session's fact.
func TestMemoryFlowsBetweenSessions(t *testing.T) {
	h, store := newMemoryHarness(
		t,
		remember(
			"c1",
			`{"action":"add","level":"project","text":"Run make check before committing."}`,
		),
		remember(
			"c2",
			`{"action":"add","level":"session","text":"The user wants tabs, not spaces."}`,
		),
		say("noted"),
		say("second turn"),
		say("new session"),
	)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "learn things")
	await(t, sub, event.TypeTurnEnd)
	facts := store.Facts(event.LevelProject, testProject, false)
	if len(facts) != 1 || facts[0].Source.Session != s.Info().ID || facts[0].Source.Call != "c1" {
		t.Fatalf("project facts = %+v", facts)
	}
	if got := s.Facts(false); len(got) != 1 || got[0].Text != "The user wants tabs, not spaces." {
		t.Fatalf("session facts = %+v", got)
	}
	submit(t, s, "a", event.Queue, "make check again")
	await(t, sub, event.TypeTurnEnd)
	if got := memoryMessages(h.model.request(3).Messages); len(got) != 0 {
		t.Fatalf("the model was told what it wrote: %q", got)
	}

	other := h.create(event.FullAccess)
	otherSub := subscribe(t, other)
	submit(t, other, "a", event.Queue, "commit this")
	await(t, otherSub, event.TypeTurnEnd)
	messages := h.model.request(4).Messages
	recalled := memoryMessages(messages)
	if len(recalled) != 1 || !strings.Contains(recalled[0], "Run make check before committing.") ||
		strings.Contains(recalled[0], "tabs") {
		t.Fatalf("the new session recalled %q", recalled)
	}
	if last := messages[len(messages)-1]; last.Text != "commit this" {
		t.Fatalf("memory comes before the input, got last %+v", last)
	}
}

// TestChangesReachTheModelAtTheNextTurn edits a fact the model saw: the
// next turn shows it changed, and a forgotten one as forgotten.
func TestChangesReachTheModelAtTheNextTurn(t *testing.T) {
	h, store := newMemoryHarness(t, say("one"), say("two"))
	by := event.FactSource{Client: "person"}
	a, err := store.Add(
		memory.Draft{Level: event.LevelMachine, Text: "Go lives in /usr/local/go."},
		by,
		false,
	)
	if err != nil {
		t.Fatal(err)
	}
	b, err := store.Add(memory.Draft{
		Level: event.LevelProject, Scope: testProject,
		Text: "Lint with golangci-lint v2.",
	}, by, false)
	if err != nil {
		t.Fatal(err)
	}
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "build it")
	await(t, sub, event.TypeTurnEnd)
	text := "Go lives in /opt/go."
	if _, err := store.Change(a.ID, memory.Edit{Text: &text}, by); err != nil {
		t.Fatal(err)
	}
	forgotten := true
	if _, err := store.Change(b.ID, memory.Edit{Forgotten: &forgotten}, by); err != nil {
		t.Fatal(err)
	}
	submit(t, s, "a", event.Queue, "again")
	await(t, sub, event.TypeTurnEnd)
	recalled := memoryMessages(h.model.request(1).Messages)
	if len(recalled) != 2 || !strings.Contains(recalled[1], "Go lives in /opt/go. (changed)") ||
		!strings.Contains(recalled[1], "Forgotten since you saw them: "+b.ID) {
		t.Fatalf("recalled %q", recalled)
	}
}

// TestAPersonMovesASessionFactToTheProject leaves a tombstone in the log
// and the fact in the store, with its id and provenance.
func TestAPersonMovesASessionFactToTheProject(t *testing.T) {
	h, store := newMemoryHarness(t)
	s := h.create(event.FullAccess)
	by := event.FactSource{Client: "person"}
	f, err := s.AddFact(memory.Draft{Text: "Use the staging bucket for uploads."}, by, false)
	if err != nil {
		t.Fatal(err)
	}
	moved, err := s.ChangeFact(f.ID, memory.Edit{Level: event.LevelProject}, by)
	if err != nil {
		t.Fatal(err)
	}
	if moved.Level != event.LevelProject || moved.Scope != testProject || moved.ID != f.ID {
		t.Fatalf("moved = %+v", moved)
	}
	if got := s.Facts(false); len(got) != 0 {
		t.Fatalf("the session still holds %+v", got)
	}
	if got, ok := store.Get(f.ID); !ok || got.Forgotten || got.Source.Client != "person" {
		t.Fatalf("the store holds %+v", got)
	}
	if got := s.FactHistory(f.ID); len(got) != 2 || got[1].Change != event.ChangeMove {
		t.Fatalf("history = %+v", got)
	}
	reloaded := h.reload(s)
	if got := reloaded.Facts(true); len(got) != 1 || !got[0].Forgotten {
		t.Fatalf("after a reload the session holds %+v", got)
	}
}

// reload loads a session again from its log in a new manager.
func (h *harness) reload(s *Session) *Session {
	h.t.Helper()
	id := s.Info().ID
	deps := *h.manager.deps
	if err := h.manager.Shutdown(); err != nil {
		h.t.Fatal(err)
	}
	manager, err := NewManager(deps)
	if err != nil {
		h.t.Fatal(err)
	}
	h.t.Cleanup(func() { _ = manager.Shutdown() })
	reloaded, err := manager.Get(id)
	if err != nil {
		h.t.Fatal(err)
	}
	return reloaded
}

// TestACompactionShowsMemoryAgain: the summary leaves memory out, so the
// facts the model saw come back right after the compaction.
func TestACompactionShowsMemoryAgain(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	h, store := newMemoryHarness(t, hold("one", started, release))
	if _, err := store.Add(memory.Draft{Level: event.LevelMachine, Text: "The disk is small."},
		event.FactSource{}, false); err != nil {
		t.Fatal(err)
	}
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "check the disk")
	<-started
	s.mu.Lock()
	err := (&turn{s: s}).compactedLocked(event.Compact{Summary: "talked"}, 1)
	messages := s.state.Conversation()
	s.mu.Unlock()
	close(release)
	await(t, sub, event.TypeTurnEnd)
	if err != nil {
		t.Fatal(err)
	}
	if got := memoryMessages(
		messages,
	); len(got) != 1 ||
		!strings.Contains(got[0], "The disk is small.") {
		t.Fatalf("after a compaction: %q", got)
	}
}
