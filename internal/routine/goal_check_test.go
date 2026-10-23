package routine

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func TestGoalCheckSharesScheduledBudget(t *testing.T) {
	for _, goalFirst := range []bool{false, true} {
		t.Run(
			map[bool]string{false: "scheduled first", true: "goal first"}[goalFirst],
			func(t *testing.T) {
				f := &fake{targets: []Target{{ID: "a", Marker: "1"}}}
				c := &clock{now: time.Now()}
				s := scheduler(t, f, c)
				s.Policy = func() (bool, int) { s.mu.Lock(); defer s.mu.Unlock(); return true, 2 }
				calls := 0
				want := &event.Verdict{Verdict: event.VerdictVerified}
				check := func(context.Context) (*event.Verdict, error) { calls++; return want, nil }
				if goalFirst {
					if got, err := s.CheckGoal(
						context.Background(),
						check,
					); err != nil ||
						got != want {
						t.Fatalf("%+v %v", got, err)
					}
				}
				s.Tick(context.Background())
				if !goalFirst {
					if got, err := s.CheckGoal(
						context.Background(),
						check,
					); err != nil ||
						got != want {
						t.Fatalf("%+v %v", got, err)
					}
				}
				if _, err := s.CheckGoal(context.Background(), check); err == nil {
					t.Fatal("exhausted budget allowed check")
				}
				if calls != 1 || len(f.runs) != 1 || len(s.runs) != 2 {
					t.Fatalf("goal calls=%d scheduled=%v spending=%d", calls, f.runs, len(s.runs))
				}
				c.now = c.now.Add(time.Hour)
				if _, err := s.CheckGoal(context.Background(), check); err != nil {
					t.Fatal(err)
				}
			},
		)
	}
}

func TestScheduledActiveGoalPreservesGoalCheckBudget(t *testing.T) {
	jev, dir := newJev(t, &jevServer{body: notDone})
	events := []event.Event{
		sessionEvent(auditedID, nil),
		{Type: event.TypeGoal, Goal: &event.GoalChange{
			ID: "g", Action: event.GoalSet, Objective: "Ship", Budget: 2,
		}},
	}
	events = append(events, work("t1")...)
	writeLog(t, dir, auditedID, events...)
	calls := 0
	want := &event.Verdict{Verdict: event.VerdictVerified}
	jev.Resolve = func() (Auditor, error) {
		return auditFunc(func(context.Context, Evidence) (*event.Verdict, error) {
			calls++
			return want, nil
		}), nil
	}
	s := scheduler(t, jev, &clock{now: time.Now()})
	s.Budget = 1
	ctx := context.Background()
	// repeated ticks also exercise the unchanged-log cache.
	s.Tick(ctx)
	s.Tick(ctx)
	if len(s.runs) != 0 {
		t.Errorf("scheduled active goal spent %d runs", len(s.runs))
	}
	got, err := s.CheckGoal(ctx, func(ctx context.Context) (*event.Verdict, error) {
		return jev.AuditGoal(ctx, events, *event.FoldGoal(events))
	})
	if err != nil || got == nil || got.Verdict != want.Verdict || calls != 1 {
		t.Fatalf("goal check: verdict=%+v error=%v calls=%d", got, err, calls)
	}
	if len(s.runs) != 1 {
		t.Fatalf("goal check spent %d runs, want 1", len(s.runs))
	}
}

func TestGoalCheckDisabled(t *testing.T) {
	s := &Scheduler{Policy: func() (bool, int) { return false, 10 }}
	if _, err := s.CheckGoal(
		context.Background(),
		func(context.Context) (*event.Verdict, error) { t.Fatal("disabled check ran"); return nil, nil },
	); err == nil {
		t.Fatal("disabled check succeeded")
	}
	if len(s.runs) != 0 {
		t.Fatal("disabled check spent budget")
	}
}

func TestGoalCheckWaitingCancellation(t *testing.T) {
	s := &Scheduler{Budget: 2}
	if !s.acquire(context.Background()) {
		t.Fatal("acquire")
	}
	defer s.release()
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() {
		_, err := s.CheckGoal(
			ctx,
			func(context.Context) (*event.Verdict, error) { t.Error("canceled waiter ran"); return nil, nil },
		)
		done <- err
	}()
	cancel()
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("%v", err)
		}
	case <-time.After(time.Second):
		t.Fatal("waiter did not cancel")
	}
	if len(s.runs) != 0 {
		t.Fatal("canceled waiter spent budget")
	}
}

func TestGoalCheckDisableDoesNotCancelActive(t *testing.T) {
	enabled := true
	s := &Scheduler{Policy: func() (bool, int) { return enabled, 2 }}
	wantErr := errors.New("check failed")
	_, err := s.CheckGoal(context.Background(), func(ctx context.Context) (*event.Verdict, error) {
		enabled = false
		if ctx.Err() != nil {
			t.Fatal(ctx.Err())
		}
		return nil, wantErr
	})
	if !errors.Is(err, wantErr) {
		t.Fatalf("%v", err)
	}
	if _, err := s.CheckGoal(
		context.Background(),
		func(context.Context) (*event.Verdict, error) { t.Fatal("disabled check ran"); return nil, nil },
	); err == nil {
		t.Fatal("disabled check succeeded")
	}
}
