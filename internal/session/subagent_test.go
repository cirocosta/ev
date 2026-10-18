package session

import (
	"context"
	"errors"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestCreateStoresTheParent(t *testing.T) {
	h := newHarness(t)
	parent := &event.Parent{Session: event.NewID(), Machine: "xps", Call: "call_1"}
	s := h.createChild(event.FullAccess, parent)
	if got := s.Info().Parent; got == nil || *got != *parent {
		t.Fatalf("loaded parent = %+v", got)
	}
	if got := s.snapshot().Session.Parent; got == nil || *got != *parent {
		t.Fatalf("session event parent = %+v", got)
	}
	other := newHarness(t)
	other.manager.deps.Dir = h.manager.deps.Dir
	infos, err := other.manager.List()
	if err != nil || len(infos) != 1 || infos[0].Parent == nil || *infos[0].Parent != *parent {
		t.Fatalf("list = %+v, %v", infos, err)
	}
}

func TestCreateRejectsAMalformedParent(t *testing.T) {
	h := newHarness(t)
	_, err := h.manager.Create(event.NewID(), h.dir, nil, event.Settings{},
		&event.Parent{Session: "nope", Call: "c1"})
	if err == nil {
		t.Fatal("created a session with a malformed parent")
	}
}

func TestSubagentsCannotStartSubagents(t *testing.T) {
	h := newHarness(t)
	top := h.create(event.FullAccess)
	middle := h.createChild(event.FullAccess, &event.Parent{Session: top.Info().ID, Call: "c1"})
	nested := &event.Parent{Session: middle.Info().ID, Call: "c2"}
	if _, err := h.manager.Create(
		event.NewID(), h.dir, nil, event.Settings{}, nested,
	); !errors.Is(err, ErrNested) {
		t.Fatalf("child of a loaded child: %v", err)
	}
	other := newHarness(t)
	other.manager.deps.Dir = h.manager.deps.Dir
	if _, err := other.manager.Create(
		event.NewID(), h.dir, nil, event.Settings{}, nested,
	); !errors.Is(err, ErrNested) {
		t.Fatalf("child of a stored child: %v", err)
	}
	if loaded := other.manager.Loaded(); len(loaded) != 0 {
		t.Fatalf("the nesting check loaded %+v", loaded)
	}
	// a second child of a top-level session is fine.
	h.createChild(event.FullAccess, &event.Parent{Session: top.Info().ID, Call: "c3"})
}

func TestLoadedExcludesStoredSessions(t *testing.T) {
	h := newHarness(t)
	stored := h.create(event.FullAccess).Info().ID
	other := newHarness(t)
	other.manager.deps.Dir = h.manager.deps.Dir
	loaded := other.create(event.FullAccess).Info().ID
	infos := other.manager.Loaded()
	if len(infos) != 1 || infos[0].ID != loaded {
		t.Fatalf("loaded = %+v, stored %s", infos, stored)
	}
}

// openTurn starts a turn in ask mode that holds in the model call until the
// test ends, and returns its agent host.
func openTurn(t *testing.T) (*Session, *Subscription, *turn) {
	t.Helper()
	started, release := make(chan struct{}), make(chan struct{})
	h := newHarness(t, hold("x", started, release))
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "go")
	<-started
	t.Cleanup(func() { close(release) })
	return s, sub, &turn{s: s}
}

func TestConcurrentApprovalsWaitInTurn(t *testing.T) {
	s, sub, host := openTurn(t)
	var wg sync.WaitGroup
	for _, id := range []string{"c1", "c2"} {
		wg.Go(func() {
			approved, err := host.Approve(t.Context(), llm.ToolCall{ID: id, Name: "shell"}, id)
			if err != nil || !approved {
				t.Errorf("approve %s: %v, %v", id, approved, err)
			}
		})
	}
	for range 2 {
		approval := await(t, sub, event.TypeApproval).Approval
		if err := s.Decide("a", event.Decision{Approval: approval.ID, Approved: true}); err != nil {
			t.Fatal(err)
		}
	}
	wg.Wait()
	if n := countType(s, event.TypeDecision); n != 2 {
		t.Fatalf("%d decisions, want 2", n)
	}
}

func TestACanceledApprovalIsWithdrawn(t *testing.T) {
	s, sub, host := openTurn(t)
	ctx, cancel := context.WithCancel(t.Context())
	result := make(chan error, 1)
	go func() {
		_, err := host.Approve(ctx, llm.ToolCall{ID: "c1", Name: "shell"}, "first")
		result <- err
	}()
	await(t, sub, event.TypeApproval)
	cancel()
	if err := <-result; !errors.Is(err, context.Canceled) {
		t.Fatalf("canceled approval: %v", err)
	}
	decision := await(t, sub, event.TypeDecision).Decision
	if decision.Approved || decision.Reason != "withdrawn" || s.snapshot().Approval != nil {
		t.Fatalf("decision = %+v", decision)
	}
	go func() {
		approved, err := host.Approve(t.Context(), llm.ToolCall{ID: "c2", Name: "shell"}, "second")
		if err == nil && !approved {
			err = errors.New("denied")
		}
		result <- err
	}()
	approval := await(t, sub, event.TypeApproval).Approval
	if err := s.Decide("a", event.Decision{Approval: approval.ID, Approved: true}); err != nil {
		t.Fatal(err)
	}
	if err := <-result; err != nil {
		t.Fatal(err)
	}
}

func TestRecoveryNamesTheChildOfAnOpenSubagentCall(t *testing.T) {
	h := newHarness(t)
	id := event.NewID()
	writeLog(
		t,
		filepath.Join(h.manager.deps.Dir, id+".jsonl"),
		event.Event{Type: event.TypeSession, Session: &event.Session{ID: id, Cwd: h.dir}},
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: "i1", Mode: event.Queue, Text: "a"},
		},
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "t1"}},
		event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "a"}, Input: "i1",
		}},
		event.Event{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{
			Role: llm.Assistant, ToolCalls: []llm.ToolCall{
				{
					ID:        "call_7",
					Name:      tool.SubagentTool,
					Arguments: []byte(`{"task":"x","machine":"xps"}`),
				},
			},
		}}},
	)
	s, err := h.manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	child := event.ChildID(id, "call_7")
	last := s.snapshot().Messages[len(s.snapshot().Messages)-1]
	want := "the server restarted before a result was recorded; subagent " + child[:12] +
		" on xps may still run; call subagent with session=" + child + " and machine=xps to wait for it"
	if last.Text != want {
		t.Fatalf("recovery text = %q", last.Text)
	}
}

func TestInstructionsDependOnSubagentsAndPlacement(t *testing.T) {
	runner := &Deps{Subagents: &fakeSubagents{}}
	placed := &Deps{Subagents: &fakeSubagents{}, Tailnet: func() bool { return true }}
	child := event.Session{Cwd: "/w", Parent: &event.Parent{Session: event.NewID(), Call: "c"}}
	for name, test := range map[string]struct {
		deps     *Deps
		info     event.Session
		has, not []string
	}{
		"no runner": {&Deps{}, event.Session{Cwd: "/w"}, nil, []string{"Subagents:", "Placement:"}},
		"runner":    {runner, event.Session{Cwd: "/w"}, []string{"Subagents:"}, []string{"Placement:"}},
		"tailnet":   {placed, event.Session{Cwd: "/w"}, []string{"Subagents:", "Placement:"}, nil},
		"child":     {placed, child, []string{"You are a subagent"}, []string{"Subagents:", "Placement:"}},
	} {
		text := test.deps.instructions(test.info)
		for _, s := range test.has {
			if !strings.Contains(text, s) {
				t.Errorf("%s: instructions lack %q", name, s)
			}
		}
		for _, s := range test.not {
			if strings.Contains(text, s) {
				t.Errorf("%s: instructions have %q", name, s)
			}
		}
	}
}

// an approval canceled while another one waits returns at once and records
// nothing.
func TestCanceledApprovalDoesNotWaitForTheOtherOne(t *testing.T) {
	s, sub, host := openTurn(t)
	go func() { _, _ = host.Approve(t.Context(), llm.ToolCall{ID: "c1", Name: "shell"}, "A") }()
	first := await(t, sub, event.TypeApproval).Approval
	ctx, cancel := context.WithCancel(t.Context())
	returned := make(chan error, 1)
	go func() {
		_, err := host.Approve(ctx, llm.ToolCall{ID: "c2", Name: "shell"}, "B")
		returned <- err
	}()
	time.Sleep(50 * time.Millisecond)
	cancel()
	select {
	case err := <-returned:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("err = %v", err)
		}
	case <-time.After(time.Second):
		t.Fatal("the canceled approval waits for the other one")
	}
	if err := s.Decide("a", event.Decision{Approval: first.ID, Approved: true}); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, e := range s.events {
		if e.Type == event.TypeApproval && e.Approval.Effect == "B" {
			t.Fatal("the canceled approval was recorded")
		}
	}
}
