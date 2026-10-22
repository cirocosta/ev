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
	if !s.acquire(ctx) {
		return nil, ctx.Err()
	}
	defer s.release()
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if !s.spend() {
		return nil, errors.New(
			"goal auditing is disabled or its hourly budget is exhausted; enable Decisions or try again later",
		)
	}
	return check(ctx)
}
