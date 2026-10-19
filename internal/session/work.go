package session

import (
	"errors"
	"sync"
)

// ErrBusy asks the caller to save again once the session's turn or the
// server's other save ends.
var ErrBusy = errors.New(
	"the session is running a turn or the server is saving another file; save again when it is idle",
)

// workGate lets one human save run at a time on a server.
type workGate struct {
	mu     sync.Mutex
	saving bool
}

func (g *workGate) reserve() error {
	g.mu.Lock()
	defer g.mu.Unlock()
	if g.saving {
		return ErrBusy
	}
	g.saving = true
	return nil
}

func (g *workGate) release() {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.saving = false
}
