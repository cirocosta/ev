package routine

import (
	"context"
	"errors"
	"net/http"

	"github.com/cirocosta/ev/internal/event"
)

// Auditor judges completion from bounded transcript evidence.
type Auditor interface {
	Audit(context.Context, Evidence) (*event.Verdict, error)
}

// NewJevAuditor returns the Typesafe transport. An empty endpoint uses JevEndpoint.
// The key callback runs once per audit; endpoint selection is immutable.
func NewJevAuditor(key func() (string, error), endpoint string) Auditor {
	return &jevAuditor{Key: key, Endpoint: endpoint}
}

type jevAuditor struct {
	Key      func() (string, error)
	Endpoint string
	Client   *http.Client
}

func (j *jevAuditor) Audit(ctx context.Context, evidence Evidence) (*event.Verdict, error) {
	if j.Key == nil {
		return nil, errors.New("completion auditing needs an API key")
	}
	key, err := j.Key()
	if err != nil {
		return nil, err
	}
	answer, err := j.ask(ctx, key, evidence)
	if err != nil {
		return nil, err
	}
	v := answer.verdict()
	v.Provider, v.Model = "typesafe", JevModel
	return &v, nil
}

func (j *Jev) audit(ctx context.Context, evidence Evidence) (*event.Verdict, error) {
	var auditor Auditor = &jevAuditor{Key: j.Key, Endpoint: j.Endpoint, Client: j.Client}
	if j.Resolve != nil {
		var err error
		auditor, err = j.Resolve()
		if err != nil {
			return nil, err
		}
	}
	if auditor == nil {
		return nil, errors.New("completion auditor is unavailable")
	}
	v, err := auditor.Audit(ctx, evidence)
	if err != nil {
		return nil, err
	}
	if v == nil {
		return nil, errors.New("completion auditor returned no verdict")
	}
	// the caller owns metadata; do not mutate an auditor's retained result.
	result := *v
	result.Evidence, result.Time = evidence.summary(), j.now()
	return &result, nil
}
