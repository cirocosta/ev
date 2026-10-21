package session

import (
	"context"
	"errors"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// pause recovery immediately after its durable turn-end write, before publication.
func pausedGeneralRecovery(t *testing.T) (*Manager, string, <-chan error, func()) {
	t.Helper()
	m, deps := generalManager(t)
	id := event.NewID()
	s, err := m.CreateGeneral(id, nil, event.Settings{})
	if err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	err = s.appendLocked(
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
	)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	// close only the journal to model an abrupt process exit.
	if err := s.journal.close(); err != nil {
		t.Fatal(err)
	}
	entered, release := make(chan struct{}), make(chan struct{})
	deps.Changed = func(session, kind string) {
		if session == id && kind == event.TypeTurnEnd {
			close(entered)
			<-release
		}
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = restarted.Shutdown() })
	if _, err := restarted.Create(
		event.NewID(),
		t.TempDir(),
		nil,
		event.Settings{},
		nil,
	); err != nil {
		t.Fatal(err)
	}
	unblock := sync.OnceFunc(func() { close(release) })
	t.Cleanup(unblock)
	result := make(chan error, 1)
	go func() { _, err := restarted.CreateGeneral(id, nil, event.Settings{}); result <- err }()
	select {
	case <-entered:
	case <-time.After(5 * time.Second):
		t.Fatal("recovery did not reach durable write")
	}
	return restarted, id, result, unblock
}

// pause recovery immediately after its durable turn-end write, before publication.
func TestGeneralRecoveryDoesNotHoldManagerLock(t *testing.T) {
	restarted, _, result, release := pausedGeneralRecovery(t)
	defer func() {
		release()
		if err := <-result; err != nil {
			t.Error(err)
		}
	}()
	// this session was already loaded before the recovery barrier.
	restarted.mu.Lock()
	var other *Session
	for _, s := range restarted.sessions {
		other = s
		break
	}
	restarted.mu.Unlock()
	if other == nil {
		t.Fatal("missing loaded session")
	}
	accessible := make(chan error, 1)
	go func() {
		got, err := restarted.Get(other.Info().ID)
		if err == nil && got != other {
			err = errors.New("different loaded session")
		}
		accessible <- err
	}()
	select {
	case err := <-accessible:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		t.Fatal("General recovery blocks unrelated loaded session")
	}
}

func TestGeneralRecoveryReservationLifecycle(t *testing.T) {
	for _, action := range []string{"retry", "fork-source", "fork-target", "delete", "shutdown"} {
		t.Run(action, func(t *testing.T) {
			m, id, result, release := pausedGeneralRecovery(t)
			released := false
			defer func() {
				if !released {
					release()
					if err := <-result; err != nil {
						t.Error(err)
					}
				}
			}()
			if _, err := m.Get(id); !errors.Is(err, ErrProvisioning) {
				t.Fatalf("get during recovery: %v", err)
			}
			if _, err := m.Create(
				id,
				t.TempDir(),
				nil,
				event.Settings{},
				nil,
			); !errors.Is(
				err,
				ErrProvisioning,
			) {
				t.Fatalf("ordinary creation bypassed reservation: %v", err)
			}
			switch action {
			case "retry":
				retry := make(chan *Session, 1)
				retryErr := make(chan error, 1)
				go func() { s, err := m.CreateGeneral(id, nil, event.Settings{}); retry <- s; retryErr <- err }()
				release()
				released = true
				if err := <-result; err != nil {
					t.Fatal(err)
				}
				s := <-retry
				if err := <-retryErr; err != nil {
					t.Fatal(err)
				}
				got, err := m.Get(id)
				if err != nil || got != s {
					t.Fatalf("retry did not share published session: %v", err)
				}
			case "fork-source", "fork-target", "delete":
				ctx, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
				defer cancel()
				var err error
				switch action {
				case "fork-source":
					_, err = m.Fork(ctx, id, event.NewID(), 1)
				case "fork-target":
					_, err = m.Fork(ctx, event.NewID(), id, 1)
				case "delete":
					err = m.Delete(ctx, id, false, false)
				}
				if !errors.Is(err, context.DeadlineExceeded) {
					t.Fatalf("operation bypassed reservation: %v", err)
				}
				release()
				released = true
				if err := <-result; err != nil {
					t.Fatal(err)
				}
			case "shutdown":
				stopped := make(chan error, 1)
				go func() { stopped <- m.Shutdown() }()
				deadline := time.Now().Add(5 * time.Second)
				for {
					m.mu.Lock()
					closed := m.closed
					m.mu.Unlock()
					if closed {
						break
					}
					if time.Now().After(deadline) {
						t.Fatal("shutdown cannot acquire manager lock")
					}
					time.Sleep(time.Millisecond)
				}
				if _, err := m.CreateGeneral(
					event.NewID(),
					nil,
					event.Settings{},
				); !errors.Is(
					err,
					ErrClosed,
				) {
					t.Fatalf("creation accepted after shutdown: %v", err)
				}
				release()
				released = true
				if err := <-result; !errors.Is(err, ErrClosed) {
					t.Fatalf("published after shutdown: %v", err)
				}
				if err := <-stopped; err != nil {
					t.Fatal(err)
				}
				m.mu.Lock()
				s := m.sessions[id]
				m.mu.Unlock()
				if s != nil {
					t.Fatal("recovery published after shutdown")
				}
				// the completed journal remains retryable by the next manager.
				again, err := NewManager(*m.deps)
				if err != nil {
					t.Fatal(err)
				}
				defer func() { _ = again.Shutdown() }()
				if _, err := again.CreateGeneral(id, nil, event.Settings{}); err != nil {
					t.Fatal(err)
				}
			}
		})
	}
}

func TestGeneralCreationRespectsForkReservation(t *testing.T) {
	for _, role := range []string{"source", "target"} {
		t.Run(role, func(t *testing.T) {
			m, _ := generalManager(t)
			source, target := event.NewID(), event.NewID()
			a := &forkAttempt{done: make(chan struct{}), cancel: func() {}}
			if err := m.reserveFork(t.Context(), a, source, target); err != nil {
				t.Fatal(err)
			}
			defer func() {
				m.mu.Lock()
				delete(m.forking, target)
				delete(m.forkSources, source)
				close(a.done)
				m.mu.Unlock()
			}()
			id := source
			if role == "target" {
				id = target
			}
			if _, err := m.CreateGeneral(
				id,
				nil,
				event.Settings{},
			); !errors.Is(
				err,
				ErrProvisioning,
			) {
				t.Fatalf("General creation bypassed fork %s reservation: %v", role, err)
			}
		})
	}
}
