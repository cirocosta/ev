package routine

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

type auditFunc func(context.Context, Evidence) (*event.Verdict, error)

func (f auditFunc) Audit(c context.Context, e Evidence) (*event.Verdict, error) { return f(c, e) }

func TestAuditResolutionForTurnAndGoal(t *testing.T) {
	dir := t.TempDir()
	events := work("turn")
	writeLog(t, dir, auditedID, events...)
	resolved, called := 0, 0
	j := &Jev{Dir: dir, Resolve: func() (Auditor, error) {
		resolved++
		return auditFunc(func(_ context.Context, e Evidence) (*event.Verdict, error) {
			called++
			if e.Objective == "" {
				t.Fatal("missing objective")
			}
			return &event.Verdict{
				Provider: "custom",
				Model:    "custom-model",
				Verdict:  event.VerdictVerified,
			}, nil
		}), nil
	}}
	data, err := j.Run(context.Background(), Target{ID: auditedID, Marker: "turn"}, nil)
	if err != nil {
		t.Fatal(err)
	}
	v := LastVerdict(&Result{Data: data})
	if v.Provider != "custom" || v.Model != "custom-model" || v.Turn != "turn" {
		t.Fatalf("%+v", v)
	}
	v, err = j.AuditGoal(context.Background(), events, event.GoalState{Objective: "finish task"})
	if err != nil || v.Provider != "custom" || resolved != 2 || called != 2 {
		t.Fatalf("%+v %v resolves=%d calls=%d", v, err, resolved, called)
	}
	j.Resolve = func() (Auditor, error) { return nil, errors.New("disabled") }
	if _, err = j.AuditGoal(context.Background(), events, event.GoalState{}); err == nil {
		t.Fatal("ignored resolver error")
	}
}

func TestSchedulerDynamicPolicy(t *testing.T) {
	f := &fake{targets: []Target{{ID: "a", Marker: "1"}, {ID: "b", Marker: "1"}}}
	s := scheduler(t, f, &clock{now: time.Now()})
	enabled, budget := false, 1
	s.Policy = func() (bool, int) { s.mu.Lock(); defer s.mu.Unlock(); return enabled, budget }
	s.Tick(context.Background())
	if len(f.runs) != 0 {
		t.Fatal("ran disabled")
	}
	enabled = true
	s.Tick(context.Background())
	if len(f.runs) != 1 {
		t.Fatalf("runs %v", f.runs)
	}
	budget = 2
	s.Tick(context.Background())
	if len(f.runs) != 2 {
		t.Fatalf("runs %v", f.runs)
	}
}

func TestRefreshDynamicPolicy(t *testing.T) {
	dir := t.TempDir()
	oldLog(t, dir, auditedID)
	g := newGate()
	close(g.release)
	s := labelScheduler(t, dir, g)
	enabled, budget := false, 1
	s.Policy = func() (bool, int) { s.mu.Lock(); defer s.mu.Unlock(); return enabled, budget }
	if _, err := s.RefreshLabel(context.Background(), auditedID); !errors.Is(err, ErrNoLabels) {
		t.Fatalf("%v", err)
	}
	if g.calls.Load() != 0 {
		t.Fatal("disabled refresh ran")
	}
	enabled = true
	if _, err := s.RefreshLabel(context.Background(), auditedID); err != nil {
		t.Fatal(err)
	}
	if g.calls.Load() != 1 || len(s.runs) != 1 {
		t.Fatal("refresh did not spend dynamic budget")
	}
	if s.spend() {
		t.Fatal("ignored exhausted budget")
	}
	enabled = false
	if s.spend() {
		t.Fatal("queued refresh ignored disable")
	}
}

func TestLegacyContinuationRecognized(t *testing.T) {
	if !isContinuation(legacyContinuationPrefix+": unfinished") ||
		!isContinuation(ContinuePrompt(nil)) {
		t.Fatal("continuation unrecognized")
	}
}

func TestGoalAuditLegacyTransportAndExportedAdapter(t *testing.T) {
	j, _ := newJev(t, &jevServer{body: notDone})
	v, err := j.AuditGoal(context.Background(), work("turn"), event.GoalState{Objective: "finish"})
	if err != nil {
		t.Fatal(err)
	}
	if v.Provider != "typesafe" || v.Model != JevModel || v.Evidence.Objective != "finish" {
		t.Fatalf("%+v", v)
	}
	adapter := NewJevAuditor(j.Key, j.Endpoint)
	v, err = adapter.Audit(context.Background(), Evidence{Objective: "finish"})
	if err != nil || v.Verdict != event.VerdictNotDone {
		t.Fatalf("%+v %v", v, err)
	}
}

func TestDisabledCompanionDoesNotDelayReenable(t *testing.T) {
	dir := t.TempDir()
	oldLog(t, dir, auditedID)
	g := newGate()
	close(g.release)
	s := labelScheduler(t, dir, g)
	s.Wait = 0
	s.Retry = 30 * time.Minute
	enabled := false
	s.Policy = func() (bool, int) { return enabled, 1 }
	s.labelRoutine().Provider = func() (llm.Provider, error) {
		if !enabled {
			return nil, errors.New("provider role is disabled")
		}
		return g, nil
	}
	s.Tick(context.Background())
	previous, err := s.Store.Get(LabelName, auditedID)
	if err != nil {
		t.Fatal(err)
	}
	if previous != nil {
		t.Fatal("disabled companion persisted a result")
	}
	enabled = true
	s.Tick(context.Background())
	if g.calls.Load() != 1 {
		t.Fatal("reenabled companion did not run immediately")
	}
}

func TestCompanionTickStopsWhenDisabledBetweenTargets(t *testing.T) {
	dir := t.TempDir()
	ids := []string{event.NewID(), event.NewID()}
	for _, id := range ids {
		oldLog(t, dir, id)
	}
	g := newGate()
	close(g.release)
	s := labelScheduler(t, dir, g)
	s.Retry = 30 * time.Minute
	enabled := true
	s.Policy = func() (bool, int) { return enabled, 2 }
	s.labelRoutine().Provider = func() (llm.Provider, error) {
		if !enabled {
			return nil, errors.New("provider role is disabled")
		}
		return g, nil
	}
	s.Done = func(Result) { enabled = false }
	s.Tick(context.Background())
	recorded := 0
	for _, id := range ids {
		result, err := s.Store.Get(LabelName, id)
		if err != nil {
			t.Fatal(err)
		}
		if result != nil {
			recorded++
			if result.Error != "" {
				t.Fatalf("disabled result: %s", result.Error)
			}
		}
	}
	if recorded != 1 {
		t.Fatalf("recorded %d results", recorded)
	}
	enabled = true
	s.Tick(context.Background())
	if g.calls.Load() != 2 {
		t.Fatal("reenabled target did not run immediately")
	}
}
