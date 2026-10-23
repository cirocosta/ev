package routine

import (
	"context"
	"errors"

	"github.com/cirocosta/ev/internal/event"
)

// CheckGoal runs an explicit goal audit in the same slot and hourly budget as
// scheduled audits. Disabling the policy does not cancel an active check.
// Scheduled routines already spend their budget and must not call this method.
func (s *Scheduler) CheckGoal(
	ctx context.Context,
	check func(context.Context) (*event.Verdict, error),
) (*event.Verdict, error) {
	var verdict *event.Verdict
	err := s.RunExplicit(ctx, func(ctx context.Context) error {
		var err error
		verdict, err = check(ctx)
		return err
	})
	return verdict, err
}

// RunExplicit shares the scheduler slot and budget with an on-demand call.
// Disabling the policy prevents new calls but does not cancel one in flight.
func (s *Scheduler) RunExplicit(ctx context.Context, run func(context.Context) error) error {
	if !s.acquire(ctx) {
		return ctx.Err()
	}
	defer s.release()
	if err := ctx.Err(); err != nil {
		return err
	}
	if !s.spend() {
		return errors.New(
			"decisions is disabled or its hourly budget is exhausted; enable Decisions or try again later",
		)
	}
	return run(ctx)
}
