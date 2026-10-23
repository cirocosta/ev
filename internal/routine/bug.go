package routine

import (
	"context"
	"encoding/json"

	"github.com/cirocosta/ev/internal/session"
)

// Bugs runs explicit reports independently of automatic background summaries.
type Bugs struct {
	Sessions  *session.Manager
	Publisher session.BugPublisher
	Build     string
}

// Name identifies scheduling results; session events own report progress.
func (*Bugs) Name() string { return "bug-report" }

// Targets visits only sources known to hold pending reports after startup discovery.
func (b *Bugs) Targets(ctx context.Context) ([]Target, error) {
	pending, err := b.Sessions.BugTargets(ctx)
	if err != nil {
		return nil, err
	}
	targets := make([]Target, len(pending))
	for i, p := range pending {
		targets[i] = Target{ID: p.Session, Marker: p.Report}
	}
	return targets, nil
}

// Run investigates one report and publishes or reconciles its issue.
func (b *Bugs) Run(ctx context.Context, t Target, _ *Result) (json.RawMessage, error) {
	err := b.Sessions.InvestigateBug(
		ctx,
		session.BugTarget{Session: t.ID, Report: t.Marker},
		b.Publisher,
		b.Build,
	)
	return json.RawMessage(`{}`), err
}
