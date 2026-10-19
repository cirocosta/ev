package session

import (
	"errors"
	"sync"
	"time"
)

// ErrBusy asks the caller to retry once server work or a human save ends.
var ErrBusy = errors.New("the server is busy with agent work or a file save; retry when it is idle")

// workGate coordinates all sessions, including children and automatic turns.
// it never calls out while locked. Work leases outlive their turns while shells run.
type workGate struct {
	mu     sync.Mutex
	active int
	saving bool
}

func (g *workGate) start() error {
	if g == nil {
		return nil
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	if g.saving {
		return ErrBusy
	}
	g.active++
	return nil
}

func (g *workGate) busy() bool {
	if g == nil {
		return false
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	return g.saving
}

func (g *workGate) end() {
	if g == nil {
		return
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	g.active--
}

func (g *workGate) reserve() error {
	g.mu.Lock()
	defer g.mu.Unlock()
	if g.saving || g.active != 0 {
		return ErrBusy
	}
	g.saving = true
	return nil
}

func (g *workGate) releaseSave() {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.saving = false
}

func (s *Session) releaseWork() {
	if !s.runningShells() {
		s.deps.work.end()
		return
	}
	go func() {
		for s.runningShells() {
			time.Sleep(25 * time.Millisecond)
		}
		s.deps.work.end()
	}()
}

func (s *Session) runningShells() bool {
	for _, p := range s.shells.List() {
		if p.Running {
			return true
		}
	}
	return false
}
