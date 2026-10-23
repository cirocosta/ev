package routine

import (
	"context"
	"encoding/json"
	"errors"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// companionTargets uses semantic source progress, not growth caused by observers.
func (l *Label) companionTargets() ([]Target, error) {
	infos, err := l.Sessions.List()
	if err != nil {
		return nil, err
	}
	var targets []Target
	for _, info := range infos {
		if info.Aside != nil || info.Parent != nil || info.General || info.Archive != nil ||
			info.Status == "closed" {
			continue
		}
		marker, err := l.Sessions.ObservationMarker(info.ID)
		if err != nil {
			// a root may disappear between listing and inspection; keep others moving.
			continue
		}
		if marker != "" {
			targets = append(targets, Target{ID: info.ID, Marker: marker})
		}
	}
	return targets, nil
}

var errCompanionBudget = errors.New(
	"the companion's hourly budget is used; try again later or raise routines.budget",
)

func (l *Label) observe(
	ctx context.Context,
	id string,
	spend func() bool,
) (json.RawMessage, error) {
	label, err := l.Sessions.ObserveWith(ctx, id, func() (llm.Provider, error) {
		provider, err := l.Provider()
		if err != nil {
			return nil, err
		}
		if spend != nil && !spend() {
			return nil, errCompanionBudget
		}
		return provider, nil
	})
	if err != nil {
		return nil, err
	}
	if label == nil {
		info, err := l.Sessions.Describe(id)
		if err != nil {
			return nil, err
		}
		label = info.Label
	}
	if label == nil {
		return nil, errors.New("nothing to summarize yet; send a message in the session first")
	}
	return json.Marshal(label)
}

// refreshCompanion never regenerates unchanged evidence or bypasses the budget.
func (s *Scheduler) refreshCompanion(
	ctx context.Context,
	l *Label,
	id string,
) (event.Label, error) {
	info, err := l.Sessions.Describe(id)
	if err != nil {
		return event.Label{}, err
	}
	marker, err := l.Sessions.ObservationMarker(id)
	if err != nil {
		return event.Label{}, err
	}
	if marker == "" {
		if label := info.Label; label != nil {
			return *label, nil
		}
		return event.Label{}, errors.New(
			"nothing to summarize yet; send a message in the session first",
		)
	}
	previous, err := s.Store.Get(LabelName, id)
	if err != nil {
		return event.Label{}, err
	}
	if _, err := s.run(ctx, l, Target{ID: id, Marker: marker}, previous); err != nil {
		return event.Label{}, err
	}
	info, err = l.Sessions.Describe(id)
	if err != nil {
		return event.Label{}, err
	}
	if info.Label == nil {
		return event.Label{}, errors.New("no accepted companion update; try refreshing again")
	}
	return *info.Label, nil
}
