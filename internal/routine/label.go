package routine

import (
	"context"
	"encoding/json"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/session"
)

// Label schedules a root's persistent companion, which owns generated sidebar data.
// The routine store keeps scheduling results, never the accepted source cursor.
type Label struct {
	Sessions *session.Manager
	Provider func() (llm.Provider, error)
}

// LabelName preserves existing refresh and scheduling interfaces.
const LabelName = "label"

// Name implements Routine.
func (*Label) Name() string { return LabelName }

// Targets lists root conversations with unobserved activity.
func (l *Label) Targets(context.Context) ([]Target, error) {
	return l.companionTargets()
}

// Run continues the root's companion through one bounded source batch.
func (l *Label) Run(ctx context.Context, target Target, _ *Result) (json.RawMessage, error) {
	return l.observe(ctx, target.ID, nil)
}
