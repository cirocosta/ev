package routine

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// ErrNoLabels tells that this scheduler does not label sessions.
var ErrNoLabels = errors.New("label routine is disabled; enable routines to refresh labels")

const (
	// refreshTimeout bounds a refresh, the wait for a scheduled run
	// included; it outlives the request (not the server), so a viewer
	// that leaves still gets the label it paid for in its next listing.
	refreshTimeout = 3 * time.Minute
	// refreshCooldown answers a refresh of an unchanged log with the
	// label made this recently, so repeated clicks cost no model call.
	refreshCooldown = time.Minute
)

// refresh is one label refresh in flight; callers asking for the same
// session meanwhile wait for it instead of starting another.
type refresh struct {
	done  chan struct{}
	label event.Label
	err   error
}

// RefreshLabel regenerates the full label even for an old or unchanged
// log. It waits for a scheduled run that holds the model, shares result
// storage and notifications with scheduled work, and joins a refresh of
// the same session already in flight.
func (s *Scheduler) RefreshLabel(ctx context.Context, id string) (event.Label, error) {
	if !event.ValidID(id) {
		return event.Label{}, errors.New("invalid session id")
	}
	label := s.labelRoutine()
	if label == nil {
		return event.Label{}, ErrNoLabels
	}
	call := s.startRefresh(label, id)
	select {
	case <-call.done:
		return call.label, call.err
	case <-ctx.Done():
		return event.Label{}, ctx.Err()
	}
}

func (s *Scheduler) labelRoutine() *Label {
	for _, r := range s.Routines {
		if label, ok := r.(*Label); ok {
			return label
		}
	}
	return nil
}

// startRefresh returns the refresh of id in flight, starting one if none
// is.
func (s *Scheduler) startRefresh(label *Label, id string) *refresh {
	s.mu.Lock()
	defer s.mu.Unlock()
	if call, ok := s.refreshes[id]; ok {
		return call
	}
	call := &refresh{done: make(chan struct{})}
	if s.refreshes == nil {
		s.refreshes = make(map[string]*refresh)
	}
	s.refreshes[id] = call
	life := s.life
	if life == nil {
		life = context.Background()
	}
	go func() {
		ctx, cancel := context.WithTimeout(life, refreshTimeout)
		defer cancel()
		call.label, call.err = s.refreshLabel(ctx, label, id)
		s.mu.Lock()
		delete(s.refreshes, id)
		s.mu.Unlock()
		close(call.done)
	}()
	return call
}

func (s *Scheduler) refreshLabel(
	ctx context.Context,
	label *Label,
	id string,
) (event.Label, error) {
	if !s.acquire(ctx) {
		return event.Label{}, errors.New("the label routine stayed busy; try again shortly")
	}
	defer s.release()
	info, err := os.Stat(filepath.Join(label.Dir, id+".jsonl"))
	if err != nil {
		return event.Label{}, err
	}
	target := Target{ID: id, Marker: fmt.Sprint(info.Size())}
	previous, err := s.Store.Get(LabelName, id)
	if err != nil {
		return event.Label{}, err
	}
	result := previous
	if !s.fresh(target, previous) {
		ran, err := s.run(ctx, label, target, previous)
		if err != nil {
			return event.Label{}, err
		}
		result = &ran
	}
	var refreshed event.Label
	err = json.Unmarshal(result.Data, &refreshed)
	return refreshed, err
}

// fresh reports whether previous labels target's log as it is now and
// was made within the cooldown.
func (s *Scheduler) fresh(target Target, previous *Result) bool {
	return previous != nil && previous.Error == "" && len(previous.Data) > 0 &&
		previous.Marker == target.Marker &&
		s.now().Sub(previous.Time) < refreshCooldown
}
