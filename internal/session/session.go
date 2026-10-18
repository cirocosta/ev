// Package session runs sessions: each one is an append-only event log plus
// the turns that extend it. Clients subscribe to the log; replay and live
// delivery use the same events.
package session

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/gx/internal/agent"
	"github.com/cirocosta/gx/internal/event"
	"github.com/cirocosta/gx/internal/shell"
	"github.com/cirocosta/gx/internal/tool"
)

// subscriberBuffer is how many events a slow subscriber may fall behind
// before it is dropped and has to reconnect.
const subscriberBuffer = 1024

var (
	// ErrNotController rejects an action from a client that does not
	// control the session.
	ErrNotController = errors.New("another client controls this session")
	// ErrClosed rejects an action on a closed session.
	ErrClosed = errors.New("the session is closed")
	// ErrNotFound reports an unknown session.
	ErrNotFound = errors.New("no such session")
)

// Session is one live session. Its methods are safe for concurrent use.
type Session struct {
	deps    *Deps
	journal *journal
	shells  *shell.Manager
	tools   *tool.Set
	turns   sync.WaitGroup

	mu         sync.Mutex
	state      event.State
	events     []event.Event
	subs       map[*Subscription]struct{}
	controller string
	activity   string
	partial    strings.Builder
	cancel     context.CancelFunc
	decision   chan bool
	closing    bool
	broken     error
}

// Info summarizes a session for listings.
type Info struct {
	ID         string    `json:"id"`
	Cwd        string    `json:"cwd"`
	Title      string    `json:"title"`
	Status     string    `json:"status"`
	Updated    time.Time `json:"updated"`
	Controller string    `json:"controller,omitzero"`
}

// Session statuses.
const (
	StatusIdle     = "idle"
	StatusRunning  = "running"
	StatusApproval = "approval"
	StatusClosed   = "closed"
)

func newSession(deps *Deps, j *journal, cwd string, env []string) *Session {
	shells := shell.New(env)
	return &Session{
		deps:    deps,
		journal: j,
		shells:  shells,
		tools:   tool.New(cwd, shells),
		subs:    make(map[*Subscription]struct{}),
	}
}

// Info returns a summary of the session.
func (s *Session) Info() Info {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.infoLocked()
}

func (s *Session) infoLocked() Info {
	info := Info{
		ID:         s.state.Session.ID,
		Cwd:        s.state.Session.Cwd,
		Title:      s.state.Title,
		Status:     StatusIdle,
		Controller: s.controller,
	}
	if n := len(s.events); n > 0 {
		info.Updated = s.events[n-1].Time
	}
	switch {
	case s.state.Closed:
		info.Status = StatusClosed
	case s.state.Approval != nil:
		info.Status = StatusApproval
	case s.state.Turn != "":
		info.Status = StatusRunning
	}
	return info
}

// Claim makes client the controller of the session.
func (s *Session) Claim(client string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.controller = client
	s.broadcastLocked(event.Event{
		Time: time.Now(), Type: event.TypeControl, Control: &event.Control{Client: client},
	})
}

// Submit accepts input from client. A retried input with a known id is
// accepted again without effect. An idle session starts a turn.
func (s *Session) Submit(client string, input event.Input) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return err
	}
	if s.state.Seen(input.ID) {
		return nil
	}
	if input.ID == "" || (input.Mode != event.Steer && input.Mode != event.Queue) {
		return errors.New("input needs an id and a mode of steer or queue")
	}
	if err := s.appendLocked(event.Event{Type: event.TypeInput, Input: &input}); err != nil {
		return err
	}
	if s.state.Turn == "" {
		s.startTurnLocked()
	}
	return nil
}

// Interrupt cancels turn if it is still running.
func (s *Session) Interrupt(client, turn string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return err
	}
	if s.state.Turn == turn && s.cancel != nil {
		s.cancel()
	}
	return nil
}

// Decide answers the waiting approval. A decision for an approval that no
// longer waits is ignored, so only the first answer counts.
func (s *Session) Decide(client string, decision event.Decision) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return err
	}
	if s.state.Approval == nil || s.state.Approval.ID != decision.Approval {
		return nil
	}
	err := s.appendLocked(event.Event{Type: event.TypeDecision, Decision: &decision})
	if err != nil {
		return err
	}
	if s.decision != nil {
		s.decision <- decision.Approved
		s.decision = nil
	}
	return nil
}

// actionLocked checks that client may act on the session. A session that
// nobody controls is claimed by the first client that acts.
func (s *Session) actionLocked(client string) error {
	switch {
	case s.broken != nil:
		return s.broken
	case s.closing || s.state.Closed:
		return ErrClosed
	case s.controller == "":
		s.controller = client
	case s.controller != client:
		return ErrNotController
	}
	return nil
}

// Close ends the session: it interrupts the running turn, drops queued
// input, stops the session's processes, and records the end.
func (s *Session) Close() error {
	s.mu.Lock()
	if s.closing || s.state.Closed {
		s.mu.Unlock()
		return nil
	}
	s.closing = true
	if s.cancel != nil {
		s.cancel()
	}
	s.mu.Unlock()
	s.turns.Wait()
	s.shells.Close()
	s.mu.Lock()
	defer s.mu.Unlock()
	err := s.discardLocked("the session was closed")
	return errors.Join(err, s.appendLocked(event.Event{Type: event.TypeClose}))
}

// shutdown stops the session for a server stop. The log stays open for a
// later load, which recovers anything left unfinished.
func (s *Session) shutdown() error {
	s.mu.Lock()
	s.closing = true
	if s.cancel != nil {
		s.cancel()
	}
	s.mu.Unlock()
	s.turns.Wait()
	s.shells.Close()
	s.mu.Lock()
	defer s.mu.Unlock()
	for sub := range s.subs {
		s.dropLocked(sub)
	}
	return s.journal.close()
}

func (s *Session) discardLocked(reason string) error {
	var err error
	for _, input := range s.state.Queue() {
		err = errors.Join(err, s.appendLocked(event.Event{
			Type: event.TypeDiscard, Discard: &event.Discard{Input: input.ID, Reason: reason},
		}))
	}
	return err
}

// appendLocked persists e, folds it into the state, and delivers it.
// Events a client waits on are synced before they are acknowledged.
func (s *Session) appendLocked(e event.Event) error {
	if s.broken != nil {
		return s.broken
	}
	e.Seq, e.Time = s.state.LastSeq+1, time.Now()
	if err := s.applyLocked(e); err != nil {
		return err
	}
	if err := s.journal.append(e, durable(e.Type)); err != nil {
		s.broken = err
		return err
	}
	s.broadcastLocked(e)
	return nil
}

func (s *Session) applyLocked(e event.Event) error {
	if err := s.state.Apply(e); err != nil {
		return err
	}
	s.events = append(s.events, e)
	return nil
}

func durable(kind string) bool {
	switch kind {
	case event.TypeSession, event.TypeInput, event.TypeDecision, event.TypeTurnEnd,
		event.TypeClose, event.TypeApproval:
		return true
	}
	return false
}

// Subscription delivers the events of a session to one client: first the
// replay, then live events on C until the subscription ends.
type Subscription struct {
	// Replay holds the persisted events after the requested sequence.
	Replay []event.Event
	// Live describes the session at the moment replay ends.
	Live event.Live
	// C delivers later events. It is closed when the subscription ends,
	// for example because the client fell too far behind.
	C <-chan event.Event

	ch chan event.Event
	s  *Session
}

// Subscribe returns the events after seq and keeps delivering new ones.
func (s *Session) Subscribe(after uint64) *Subscription {
	s.mu.Lock()
	defer s.mu.Unlock()
	ch := make(chan event.Event, subscriberBuffer)
	sub := &Subscription{
		Replay: slices.Clone(s.events[min(after, uint64(len(s.events))):]),
		Live: event.Live{
			Status:     event.Status{Activity: s.activity},
			Partial:    s.partial.String(),
			Controller: s.controller,
		},
		C:  ch,
		ch: ch,
		s:  s,
	}
	s.subs[sub] = struct{}{}
	return sub
}

// Close ends the subscription.
func (sub *Subscription) Close() {
	sub.s.mu.Lock()
	defer sub.s.mu.Unlock()
	sub.s.dropLocked(sub)
}

func (s *Session) dropLocked(sub *Subscription) {
	if _, ok := s.subs[sub]; ok {
		delete(s.subs, sub)
		close(sub.ch)
	}
}

// broadcastLocked delivers e without blocking. A subscriber that cannot
// keep up misses live frames, and is dropped on a persisted event, which it
// would otherwise lose.
func (s *Session) broadcastLocked(e event.Event) {
	for sub := range s.subs {
		select {
		case sub.ch <- e:
		default:
			if e.Seq != 0 {
				s.dropLocked(sub)
			}
		}
	}
}

func newID() string {
	var b [16]byte
	_, _ = rand.Read(b[:])
	return hex.EncodeToString(b[:])
}

// ValidID reports whether id is a session or input id: 32 lowercase hex
// characters.
func ValidID(id string) bool {
	if len(id) != 32 {
		return false
	}
	_, err := hex.DecodeString(id)
	return err == nil && strings.ToLower(id) == id
}

var _ agent.Host = (*turn)(nil)
