package attach

import (
	"context"
	"errors"
	"sync"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/voice"
)

// Target is what a voice attachment talks to: now one session, on this
// machine or another; later perhaps the whole cluster.
type Target interface {
	// Handoff is the bounded context given at connect: what the target
	// is, where it stands, and the tail of its conversation.
	Handoff(ctx context.Context) (string, error)
	// Submit gives a delegation to the target and returns its input id.
	Submit(ctx context.Context, r voice.Request) (string, error)
	// Updates carries progress, results, and status changes of requests,
	// and closes when the target goes away.
	Updates() <-chan Update
	// Record appends a voice event to the target's log.
	Record(ctx context.Context, v event.Voice) error
	// Err says why Updates closed.
	Err() error
	Close() error
}

// ErrSessionClosed ends voice on a session that closed.
var ErrSessionClosed = errors.New("the session was closed")

// link is how a session target reaches its session: in process, or
// through the server of its machine.
type link interface {
	submit(ctx context.Context, input event.Input) error
	record(ctx context.Context, v event.Voice) error
	// follow delivers the session's log, then a live frame, then new
	// events, until ctx ends or handle fails.
	follow(ctx context.Context, handle func(event.Event) error) error
	label(ctx context.Context) *event.Label
}

// sessionTarget is a Target of one session. It follows the session's log
// from the start, so that the handoff and the request updates come from
// the same fold that every client runs.
type sessionTarget struct {
	link    link
	machine string
	cancel  context.CancelFunc
	updates chan Update
	ready   chan struct{}
	done    chan struct{}

	mu      sync.Mutex
	tracker *tracker
	err     error
}

func newSessionTarget(l link, machine string) *sessionTarget {
	ctx, cancel := context.WithCancel(context.Background())
	t := &sessionTarget{
		link:    l,
		machine: machine,
		cancel:  cancel,
		updates: make(chan Update, 256),
		ready:   make(chan struct{}),
		done:    make(chan struct{}),
		tracker: newTracker(),
	}
	go t.run(ctx)
	return t
}

func (t *sessionTarget) run(ctx context.Context) {
	defer close(t.done)
	defer close(t.updates)
	var readyOnce sync.Once
	err := t.link.follow(ctx, func(e event.Event) error {
		if e.Type == event.TypeLive {
			defer readyOnce.Do(func() { close(t.ready) })
		}
		return t.handle(ctx, e)
	})
	t.mu.Lock()
	t.err = err
	t.mu.Unlock()
}

// handle folds one event and passes on the updates it caused; a closed
// session ends the stream.
func (t *sessionTarget) handle(ctx context.Context, e event.Event) error {
	t.mu.Lock()
	updates, err := t.tracker.apply(e)
	closed := t.tracker.closed
	t.mu.Unlock()
	for _, u := range updates {
		select {
		case t.updates <- u:
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	if err == nil && closed {
		err = ErrSessionClosed
	}
	return err
}

func (t *sessionTarget) Handoff(ctx context.Context) (string, error) {
	select {
	case <-t.ready:
	case <-t.done:
		return "", t.Err()
	case <-ctx.Done():
		return "", ctx.Err()
	}
	label := t.link.label(ctx)
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.tracker.state.Closed {
		return "", ErrSessionClosed
	}
	return handoff(&t.tracker.state, label, t.machine), nil
}

func (t *sessionTarget) Submit(ctx context.Context, r voice.Request) (string, error) {
	id := event.NewID()
	t.mu.Lock()
	t.tracker.track(request{id: r.ID, revision: r.Revision, input: id, text: r.HumanText})
	t.mu.Unlock()
	err := t.link.submit(ctx, event.Input{
		ID:   id,
		Mode: event.Steer,
		Text: r.Text,
		Voice: &event.VoiceInput{
			Request: r.ID, Human: r.HumanText, Revision: r.Revision, Correction: r.Correction,
		},
	})
	if err != nil {
		// the request reports failed; a late copy of its input must not
		// report progress after that.
		t.mu.Lock()
		delete(t.tracker.pending, id)
		t.mu.Unlock()
	}
	return id, err
}

func (t *sessionTarget) Updates() <-chan Update { return t.updates }

func (t *sessionTarget) Record(ctx context.Context, v event.Voice) error {
	return t.link.record(ctx, v)
}

func (t *sessionTarget) Err() error {
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.err
}

func (t *sessionTarget) Close() error {
	t.cancel()
	<-t.done
	return nil
}

// localLink reaches a session of this server in process.
type localLink struct {
	s      *session.Session
	client string
	labels func(id string) *event.Label
}

func (l *localLink) submit(_ context.Context, input event.Input) error {
	return l.s.Submit(l.client, input)
}

func (l *localLink) record(_ context.Context, v event.Voice) error {
	return l.s.Voice(l.client, v)
}

func (l *localLink) label(context.Context) *event.Label {
	if l.labels == nil {
		return nil
	}
	return l.labels(l.s.Info().ID)
}

// follow subscribes again after the session drops a subscriber that fell
// behind, from the last event it delivered.
func (l *localLink) follow(ctx context.Context, handle func(event.Event) error) error {
	var after uint64
	for {
		sub, err := l.s.Subscribe(after, "")
		if err != nil {
			return err
		}
		after, err = deliver(ctx, sub, after, handle)
		sub.Close()
		if err != nil {
			return err
		}
	}
}

// deliver hands the events of one subscription to handle and returns the
// last sequence it delivered; a nil error means the subscription ended.
func deliver(
	ctx context.Context,
	sub *session.Subscription,
	after uint64,
	handle func(event.Event) error,
) (uint64, error) {
	for _, e := range sub.Replay {
		if err := handle(e); err != nil {
			return after, err
		}
		after = e.Seq
	}
	live := sub.Live
	if err := handle(event.Event{Type: event.TypeLive, Live: &live}); err != nil {
		return after, err
	}
	return deliverLive(ctx, sub, after, handle)
}

// deliverLive hands the live events of a subscription to handle.
func deliverLive(
	ctx context.Context,
	sub *session.Subscription,
	after uint64,
	handle func(event.Event) error,
) (uint64, error) {
	for {
		select {
		case <-ctx.Done():
			return after, ctx.Err()
		case e, ok := <-sub.C:
			if !ok {
				return after, nil
			}
			if err := handle(e); err != nil {
				return after, err
			}
			after = max(after, e.Seq)
		}
	}
}

// remoteLink reaches a session through the server of its machine; only
// text crosses the network.
type remoteLink struct {
	c  *client.Client
	id string
}

func (l *remoteLink) submit(ctx context.Context, input event.Input) error {
	return l.c.Submit(ctx, l.id, input)
}

func (l *remoteLink) record(ctx context.Context, v event.Voice) error {
	return l.c.Voice(ctx, l.id, v)
}

func (l *remoteLink) follow(ctx context.Context, handle func(event.Event) error) error {
	return l.c.Follow(ctx, client.FollowOptions{Session: l.id}, handle)
}

func (l *remoteLink) label(ctx context.Context) *event.Label {
	infos, err := l.c.List(ctx)
	if err != nil {
		return nil
	}
	for _, info := range infos {
		if info.ID == l.id {
			return info.Label
		}
	}
	return nil
}
