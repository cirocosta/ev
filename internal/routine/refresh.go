package routine

import (
	"context"
	"errors"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// ErrNoLabels tells that this scheduler does not label sessions.
var ErrNoLabels = errors.New("label routine is disabled; enable routines to refresh labels")

// refreshTimeout includes the wait for scheduled work and outlives the request.
const refreshTimeout = 3 * time.Minute

// refresh is one label refresh in flight; callers asking for the same
// session meanwhile wait for it instead of starting another.
type refresh struct {
	done  chan struct{}
	label event.Label
	err   error
}

// RefreshLabel processes the next source batch, returning accepted root data
// without inference when unchanged. Concurrent requests share scheduled work.
func (s *Scheduler) RefreshLabel(ctx context.Context, id string) (event.Label, error) {
	if !event.ValidID(id) {
		return event.Label{}, errors.New("invalid session id")
	}
	if enabled, _ := s.policy(); !enabled {
		return event.Label{}, ErrNoLabels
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
	return s.refreshCompanion(ctx, label, id)
}
