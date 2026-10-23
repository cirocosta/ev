package session

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// ErrProvisioning reports a recorded intent which is not yet runnable.
var ErrProvisioning = errors.New(
	"workspace provisioning is incomplete; retry the original creation request",
)

const maxProvisioningBytes = 1 << 20

// pendingJournal belongs to exactly one creation attempt, never a Session.
// After any uncertain write it must be closed and recovered, not reused.
type pendingJournal struct {
	journal *journal
	state   event.State
	events  []event.Event
	broken  error
	syncDir func() error
	// touch, when set, hears of each write, which may change a listing.
	touch func()
}

func syncDirectory(path string) error {
	dir, err := os.Open(path)
	if err != nil {
		return err
	}
	defer func() { _ = dir.Close() }()
	return dir.Sync()
}

// recoverPending recovers the pending journal of id, whose writes
// change what List returns.
func (m *Manager) recoverPending(id string) (*pendingJournal, error) {
	p, err := recoverPending(m.path(id))
	// recovery cuts a torn last line.
	m.deps.touch()
	if p != nil {
		p.touch = m.deps.touch
	}
	return p, err
}

// createPending starts the pending journal of id, whose writes change
// what List returns.
func (m *Manager) createPending(id string) (*pendingJournal, error) {
	p, err := createPending(m.path(id))
	if p != nil {
		p.touch = m.deps.touch
	}
	return p, err
}

// recoverPending repairs only while the caller holds the exclusive reservation.
// Readable recovered bytes are not authority until both sync barriers succeed.
func recoverPending(path string) (*pendingJournal, error) {
	j, events, err := openJournal(path)
	if err != nil {
		return nil, err
	}
	return recoverJournal(j, events, func() error { return syncDirectory(filepath.Dir(path)) })
}

func recoverJournal(
	j *journal,
	events []event.Event,
	syncDir func() error,
) (*pendingJournal, error) {
	var err error
	p := &pendingJournal{journal: j, events: events, syncDir: syncDir}
	for _, e := range events {
		if err = p.state.Apply(e); err != nil {
			break
		}
	}
	if err == nil {
		err = j.file.Sync()
	}
	if err == nil {
		err = p.syncDir()
	}
	if err != nil {
		_ = j.close()
		return nil, err
	}
	return p, nil
}

func createPending(path string) (*pendingJournal, error) {
	j, err := createJournal(path)
	if err != nil {
		return nil, err
	}
	return &pendingJournal{
		journal: j,
		syncDir: func() error { return syncDirectory(filepath.Dir(path)) },
	}, nil
}

func (p *pendingJournal) append(e event.Event) error {
	if p.broken != nil {
		return p.broken
	}
	e.Seq, e.Time = p.state.LastSeq+1, time.Now()
	data, err := encode(e)
	if err != nil {
		return err
	}

	if err = p.journal.fits(len(data), p.limit(e.Type)); err != nil {
		return err
	}
	// Validate through the one fold before writing, but never expose the new
	// state unless the file and directory barriers have both succeeded.
	next, err := p.next(e)
	if err != nil {
		return err
	}

	if err = p.journal.write(data, true); err == nil {
		err = p.syncDir()
	}
	if err != nil {
		p.broken = fmt.Errorf(
			"workspace journal durability is uncertain; retry the original request: %w",
			err,
		)
		_ = p.journal.close()
		p.touched()
		return p.broken
	}
	p.state = next
	p.events = append(p.events, e)
	p.touched()
	return nil
}

func (p *pendingJournal) touched() {
	if p.touch != nil {
		p.touch()
	}
}

func (p *pendingJournal) close() error {
	if p.broken != nil {
		return nil
	}
	return p.journal.close()
}

func pendingLimit(kind string) int64 {
	if kind == event.TypeDelete {
		return maxLogBytes + endingHeadroom
	}
	return maxProvisioningBytes
}

func (p *pendingJournal) limit(kind string) int64 {
	if p.state.Session.Companion != nil {
		return maxLogBytes
	}
	return pendingLimit(kind)
}

func (p *pendingJournal) next(e event.Event) (event.State, error) {
	var next event.State
	if p.state.Session.Companion != nil {
		next = p.state
	} else {
		for _, prior := range p.events {
			if err := next.Apply(prior); err != nil {
				return next, err
			}
		}
	}
	err := next.Apply(e)
	return next, err
}
