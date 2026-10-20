package routine

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"

	"github.com/cirocosta/ev/internal/event"
)

// ErrBusy asks the caller to retry after the current routine finishes.
var ErrBusy = errors.New("routines are busy; try refreshing again shortly")

// RefreshLabel regenerates the full label even for an old or unchanged log.
// It shares execution, result storage, and notifications with scheduled work.
func (s *Scheduler) RefreshLabel(ctx context.Context, id string) (event.Label, error) {
	if !event.ValidID(id) {
		return event.Label{}, errors.New("invalid session id")
	}
	if !s.execution.TryLock() {
		return event.Label{}, ErrBusy
	}
	defer s.execution.Unlock()
	for _, r := range s.Routines {
		if label, ok := r.(*Label); ok {
			return s.refreshLabel(ctx, label, id)
		}
	}
	return event.Label{}, errors.New("label routine is disabled; enable routines to refresh labels")
}

func (s *Scheduler) refreshLabel(
	ctx context.Context,
	label *Label,
	id string,
) (event.Label, error) {
	if err := ctx.Err(); err != nil {
		return event.Label{}, err
	}
	info, err := os.Stat(filepath.Join(label.Dir, id+".jsonl"))
	if err != nil {
		return event.Label{}, err
	}
	previous, err := s.Store.Get(LabelName, id)
	if err != nil {
		return event.Label{}, err
	}
	result, err := s.run(ctx, label, Target{ID: id, Marker: fmt.Sprint(info.Size())}, previous)
	if err != nil {
		return event.Label{}, err
	}
	var refreshed event.Label
	err = json.Unmarshal(result.Data, &refreshed)
	return refreshed, err
}
