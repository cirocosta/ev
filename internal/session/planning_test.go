package session

import (
	"context"
	"fmt"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestPlanningPrepareLifecycle(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.Ask)
	if err := s.SetPlanning("a", true); err != nil {
		t.Fatal(err)
	}
	if s.state.Turn != "" {
		t.Fatal("mode started turn")
	}
	planningTestTurn(t, s, true)
	host := &turn{s: s}
	if err := host.prepare(context.Background()); err != nil {
		t.Fatal(err)
	}
	if err := host.prepare(context.Background()); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	if len(s.state.Messages) != 1 || !s.state.Messages[0].Planning {
		t.Fatal("missing or duplicate planning context")
	}
	s.state.Compact.Start = len(s.state.Messages)
	s.mu.Unlock()
	if err := host.prepare(context.Background()); err != nil {
		t.Fatal(err)
	}
	if err := s.SetPlanning("b", false); err != ErrNotController {
		t.Fatalf("unauthorized: %v", err)
	}
	if err := s.SetPlanning("a", false); err != ErrBusy {
		t.Fatalf("working: %v", err)
	}
	planningTestTurn(t, s, false)
	if err := s.SetPlanning("a", false); err != nil {
		t.Fatal(err)
	}
	planningTestTurn(t, s, true)
	if err := host.prepare(context.Background()); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.state.Messages) != 3 || s.state.Messages[2].Text != normalPlanningContext {
		t.Fatal("missing restored/normal context")
	}
}

func planningTestTurn(t *testing.T, s *Session, start bool) {
	t.Helper()
	s.mu.Lock()
	defer s.mu.Unlock()
	e := event.Event{
		Type:    event.TypeTurnEnd,
		TurnEnd: &event.TurnEnd{ID: s.state.Turn, Status: event.Done},
	}
	if start {
		e = event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: event.NewID()}}
	}
	if err := s.appendLocked(e); err != nil {
		t.Fatal(err)
	}
}

func TestPlanningNativeAndRecovery(t *testing.T) {
	h := newHarness(t, say("draft"))
	s := h.create(event.Ask)
	if err := s.SetPlanning("a", true); err != nil {
		t.Fatal(err)
	}
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "plan the change")
	await(t, sub, event.TypeTurnEnd)
	found := false
	for _, m := range h.model.request(0).Messages {
		found = found || m.Text == planningContext(".ev.local/plans/"+s.Info().ID+".md")
	}
	if !found {
		t.Fatal("provider missing planning guidance")
	}
	id := s.Info().ID
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	other := newHarness(t)
	other.manager.deps.Dir = h.manager.deps.Dir
	recovered, err := other.manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	recovered.mu.Lock()
	defer recovered.mu.Unlock()
	if recovered.state.Planning == nil || !recovered.state.Planning.Enabled {
		t.Fatal("lost planning mode on replay")
	}
}

func TestPlanningRejectsSavingQueuedAndGoals(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.Ask)
	s.mu.Lock()
	s.saving = true
	s.mu.Unlock()
	if err := s.SetPlanning("a", true); err != ErrBusy {
		t.Fatalf("saving: %v", err)
	}
	s.mu.Lock()
	s.saving = false
	if err := s.appendLocked(
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: event.NewID(), Text: "queued", Mode: event.Queue},
		},
	); err != nil {
		t.Fatal(err)
	}
	s.mu.Unlock()
	if err := s.SetPlanning("a", true); err != ErrBusy {
		t.Fatalf("queued: %v", err)
	}
	s.mu.Lock()
	if err := s.discardLocked("test"); err != nil {
		t.Fatal(err)
	}
	s.state.Goal = &event.GoalState{Status: event.GoalWorking}
	s.mu.Unlock()
	if err := s.SetPlanning("a", true); err == nil {
		t.Fatal("accepted working goal")
	}
	s.mu.Lock()
	s.state.Goal = nil
	s.mu.Unlock()
	if err := s.SetPlanning("a", true); err != nil {
		t.Fatal(err)
	}
}

func TestPlanningRejectsPausedDelegations(t *testing.T) {
	for _, status := range []string{"running", event.Done} {
		t.Run(status, func(t *testing.T) {
			h := newHarness(t)
			s := h.create(event.Ask)
			s.mu.Lock()
			child := event.ChildID(s.state.Session.ID, "call")
			for _, d := range []event.Delegation{
				{Action: "start", Child: child, Call: "call", Task: "research", Permissions: event.Ask, Status: "starting"},
				{Action: "update", Child: child, Status: status},
				{Action: "pause"},
			} {
				if err := s.appendLocked(
					event.Event{Type: event.TypeDelegation, Delegation: &d},
				); err != nil {
					t.Fatal(err)
				}
			}
			s.mu.Unlock()
			assertPlanningBusyUnchanged(t, s)
			id := s.Info().ID
			if err := h.manager.Shutdown(); err != nil {
				t.Fatal(err)
			}
			other := newHarness(t)
			other.manager.deps.Dir = h.manager.deps.Dir
			recovered, err := other.manager.Get(id)
			if err != nil {
				t.Fatal(err)
			}
			assertPlanningBusyUnchanged(t, recovered)
		})
	}
}

func assertPlanningBusyUnchanged(t *testing.T, s *Session) {
	t.Helper()
	s.mu.Lock()
	seq := s.state.LastSeq
	s.mu.Unlock()
	if err := s.SetPlanning("a", true); err != ErrBusy {
		t.Errorf("paused delegation: got %v, want ErrBusy", err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.LastSeq != seq || s.state.Planning != nil {
		t.Error("rejected switch appended a planning event")
	}
}

func TestPlanningBlocksGoalSetWithAuditor(t *testing.T) {
	h := newHarness(t)
	jev := &auditor{}
	h.manager.deps.AuditGoal = jev.audit
	s := h.create(event.Ask)
	if err := s.SetPlanning("a", true); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	seq := s.state.LastSeq
	s.mu.Unlock()
	err := s.Goal("a", event.GoalChange{Action: event.GoalSet, Objective: "Ship it"})
	if err == nil || err == ErrNoAuditor || !strings.Contains(err.Error(), "/plan off") {
		t.Fatalf("goal set with auditor: %v", err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.LastSeq != seq || s.state.Goal != nil || s.state.Turn != "" {
		t.Fatal("blocked goal changed state or started work")
	}
}

func TestPlanningBlocksRealPausedGoalResume(t *testing.T) {
	h := newHarness(t, say("partial"), say("finished"))
	jev := &auditor{verdicts: []string{event.VerdictUncertain, event.VerdictVerified}}
	h.manager.deps.AuditGoal = jev.audit
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	if err := s.Goal(
		"a",
		event.GoalChange{Action: event.GoalSet, Objective: "Ship it"},
	); err != nil {
		t.Fatal(err)
	}
	if goal := awaitGoal(t, s, sub, event.GoalAudit); goal.Status != event.GoalPaused {
		t.Fatalf("goal not paused: %+v", goal)
	}
	if err := s.SetPlanning("a", true); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	seq := s.state.LastSeq
	s.mu.Unlock()
	if err := s.Goal(
		"a",
		event.GoalChange{Action: event.GoalResume},
	); err == nil ||
		!strings.Contains(err.Error(), "/plan off") {
		t.Fatalf("resume while planning: %v", err)
	}
	s.mu.Lock()
	unchanged := s.state.LastSeq == seq && s.state.Goal.Status == event.GoalPaused &&
		s.state.Turn == ""
	s.mu.Unlock()
	if !unchanged {
		t.Fatal("blocked resume changed state or started work")
	}
	if err := s.SetPlanning("a", false); err != nil {
		t.Fatal(err)
	}
	if err := s.Goal("a", event.GoalChange{Action: event.GoalResume}); err != nil {
		t.Fatal(err)
	}
	if goal := awaitGoal(t, s, sub, event.GoalAudit); goal.Status != event.GoalVerified {
		t.Fatalf("resumed goal: %+v", goal)
	}
}

func TestPlanningForkPrepareRestoresNormalContext(t *testing.T) {
	for _, compacted := range []bool{false, true} {
		t.Run(fmt.Sprint(compacted), func(t *testing.T) {
			h := newHarness(t)
			s := h.create(event.Ask)
			if err := s.SetPlanning("a", true); err != nil {
				t.Fatal(err)
			}
			planningTestTurn(t, s, true)
			if err := (&turn{s: s}).prepare(context.Background()); err != nil {
				t.Fatal(err)
			}
			s.mu.Lock()
			seq := s.state.LastSeq
			s.mu.Unlock()
			planningTestTurn(t, s, false)
			fork, err := h.manager.Fork(context.Background(), s.Info().ID, event.NewID(), seq)
			if err != nil {
				t.Fatal(err)
			}
			fork.mu.Lock()
			if fork.state.Planning != nil {
				t.Fatal("fork inherited planning mode")
			}
			if compacted {
				fork.state.Compact.Start = len(fork.state.Messages)
			}
			fork.mu.Unlock()
			planningTestTurn(t, fork, true)
			host := &turn{s: fork}
			if err := host.prepare(context.Background()); err != nil {
				t.Fatal(err)
			}
			if err := host.prepare(context.Background()); err != nil {
				t.Fatal(err)
			}
			fork.mu.Lock()
			defer fork.mu.Unlock()
			messages := fork.state.Messages
			if len(messages) != 2 || messages[1].Text != normalPlanningContext ||
				!messages[1].Planning {
				t.Fatalf("fork context: %+v", messages)
			}
		})
	}
}
