package session

import (
	"context"
	"errors"
	"strings"
	"sync"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// auditor plays scripted verdicts and records what it judged.
type auditor struct {
	mu       sync.Mutex
	verdicts []string
	goals    []event.GoalState
	err      error
}

func (a *auditor) audit(
	_ context.Context,
	_ []event.Event,
	goal event.GoalState,
) (*event.Verdict, error) {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.goals = append(a.goals, goal)
	if a.err != nil {
		return nil, a.err
	}
	next := event.VerdictVerified
	if len(a.verdicts) > 0 {
		next, a.verdicts = a.verdicts[0], a.verdicts[1:]
	}
	return &event.Verdict{Verdict: next, Reason: "reason " + next}, nil
}

// awaitGoal folds through the matching event, not the live state: the
// session may have already completed another turn before we read it.
func awaitGoal(t *testing.T, s *Session, sub *Subscription, action string) event.GoalState {
	t.Helper()
	for {
		e := await(t, sub, event.TypeGoal)
		if e.Goal.Action == action {
			s.mu.Lock()
			defer s.mu.Unlock()
			return *event.FoldGoal(s.events[:e.Seq])
		}
	}
}

// TestAGoalWorksUntilJevVerifiesIt sets a goal: its objective runs as a
// turn, Jev finds it unfinished, a continuation with Jev's reason runs
// the next turn, and Jev's verification ends the goal.
func TestAGoalWorksUntilJevVerifiesIt(t *testing.T) {
	h := newHarness(t, say("half done"), say("all done"))
	jev := &auditor{verdicts: []string{event.VerdictNotDone, event.VerdictVerified}}
	h.manager.deps.AuditGoal = jev.audit
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	if err := s.Goal(
		"a",
		event.GoalChange{Action: event.GoalSet, Objective: "Add the parser"},
	); err != nil {
		t.Fatal(err)
	}
	first := awaitGoal(t, s, sub, event.GoalAudit)
	if first.Status != event.GoalWorking || first.Used != 1 ||
		first.Budget != event.DefaultGoalBudget {
		t.Fatalf("after not done: %+v", first)
	}
	done := awaitGoal(t, s, sub, event.GoalAudit)
	if done.Status != event.GoalVerified || done.Used != 2 || len(done.Audits) != 2 {
		t.Fatalf("after verified: %+v", done)
	}
	steer := h.model.request(1).Messages
	last := steer[len(steer)-1].Text
	if !strings.Contains(last, "reason not_done") || !strings.Contains(last, "Add the parser") {
		t.Errorf("the continuation says %q", last)
	}
	if jev.goals[1].Objective != "Add the parser" {
		t.Errorf("judged %+v", jev.goals[1])
	}
}

// TestAGoalPausesForTheReader pauses on an uncertain verdict, when its
// budget runs out, and when Jev cannot judge; resume runs it again.
func TestAGoalPausesForTheReader(t *testing.T) {
	h := newHarness(t, say("one"), say("two"), say("three"))
	jev := &auditor{verdicts: []string{event.VerdictNotDone, event.VerdictUncertain}}
	h.manager.deps.AuditGoal = jev.audit
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	err := s.Goal("a", event.GoalChange{Action: event.GoalSet, Objective: "Ship it", Budget: 1})
	if err != nil {
		t.Fatal(err)
	}
	paused := awaitGoal(t, s, sub, event.GoalAudit)
	if paused.Status != event.GoalPaused || !strings.HasPrefix(paused.Reason, "Used its 1 turns") {
		t.Fatalf("over budget: %+v", paused)
	}
	if err := s.Goal("a", event.GoalChange{Action: event.GoalEdit, Budget: 5}); err != nil {
		t.Fatal(err)
	}
	if err := s.Goal("a", event.GoalChange{Action: event.GoalResume}); err != nil {
		t.Fatal(err)
	}
	uncertain := awaitGoal(t, s, sub, event.GoalAudit)
	if uncertain.Status != event.GoalPaused || uncertain.Reason != "reason uncertain" {
		t.Fatalf("uncertain: %+v", uncertain)
	}
	jev.mu.Lock()
	jev.err = errors.New("no key")
	jev.mu.Unlock()
	if err := s.Goal("a", event.GoalChange{Action: event.GoalResume}); err != nil {
		t.Fatal(err)
	}
	failed := awaitGoal(t, s, sub, event.GoalPause)
	if !strings.Contains(failed.Reason, "The completion auditor could not judge the turn: no key") {
		t.Errorf("unavailable: %+v", failed)
	}
	if err := s.Goal("a", event.GoalChange{Action: event.GoalClear}); err != nil {
		t.Fatal(err)
	}
	if got := s.Info().Goal; got == nil || got.Status != event.GoalCleared {
		t.Errorf("cleared: %+v", got)
	}
}

// TestGoalsNeedJevAndControl refuses a goal without an auditor, from a
// client without control, and a change to no goal.
func TestGoalsNeedJevAndControl(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	if err := s.Goal(
		"a",
		event.GoalChange{Action: event.GoalSet, Objective: "x"},
	); !errors.Is(
		err,
		ErrNoAuditor,
	) {
		t.Errorf("without Jev: %v", err)
	}
	h.manager.deps.AuditGoal = (&auditor{}).audit
	if err := s.Goal("a", event.GoalChange{Action: event.GoalPause}); err == nil {
		t.Error("paused no goal")
	}
	s.Claim("a")
	if err := s.Goal(
		"b",
		event.GoalChange{Action: event.GoalSet, Objective: "x"},
	); !errors.Is(
		err,
		ErrNotController,
	) {
		t.Errorf("from another client: %v", err)
	}
	if err := s.Goal("a", event.GoalChange{Action: "fly"}); err == nil {
		t.Error("an unknown action")
	}
}

func TestGoalAuditAvailabilityOutsideLock(t *testing.T) {
	h := newHarness(t, say("done"))
	h.manager.deps.AuditGoal = (&auditor{}).audit
	s := h.create(event.FullAccess)
	available := false
	calls := 0
	h.manager.deps.AuditAvailable = func() bool {
		calls++
		if !s.mu.TryLock() {
			t.Error("availability callback holds session lock")
			return false
		}
		s.mu.Unlock()
		return available
	}
	change := event.GoalChange{Action: event.GoalSet, Objective: "work"}
	if err := s.Goal("a", change); !errors.Is(err, ErrNoAuditor) {
		t.Fatalf("disabled: %v", err)
	}
	if s.Info().Goal != nil {
		t.Fatal("disabled goal recorded")
	}
	available = true
	if err := s.Goal("a", change); err != nil {
		t.Fatal(err)
	}
	if calls != 2 {
		t.Fatalf("availability calls: %d", calls)
	}
}

func TestGoalResumeRequiresAvailableAuditor(t *testing.T) {
	h := newHarness(t, say("one"), say("unexpected"))
	h.manager.deps.AuditGoal = (&auditor{verdicts: []string{event.VerdictNotDone}}).audit
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	if err := s.Goal(
		"a",
		event.GoalChange{Action: event.GoalSet, Objective: "work", Budget: 1},
	); err != nil {
		t.Fatal(err)
	}
	awaitGoal(t, s, sub, event.GoalAudit)
	h.manager.deps.AuditAvailable = func() bool {
		if !s.mu.TryLock() {
			t.Error("availability callback holds session lock")
			return false
		}
		s.mu.Unlock()
		return false
	}
	s.mu.Lock()
	before := len(s.events)
	s.mu.Unlock()
	if err := s.Goal(
		"a",
		event.GoalChange{Action: event.GoalResume},
	); !errors.Is(
		err,
		ErrNoAuditor,
	) {
		t.Errorf("resume: %v", err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.events) != before || s.state.Turn != "" {
		t.Error("disabled resume recorded input or started turn")
	}
}
