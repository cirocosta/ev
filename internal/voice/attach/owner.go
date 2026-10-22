// Package attach runs a server's voice: one spoken conversation at a
// time, attached to a target such as a session, with its state and
// events streamed to clients. Audio stays on the machine of the server
// that owns the voice; a target on another machine gets only text.
package attach

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/voice"
	"github.com/cirocosta/ev/internal/voice/audio"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

// subscriberBuffer is how many frames a slow client may fall behind
// before its stream is dropped and it has to reconnect.
const subscriberBuffer = 256

// Config configures an Owner.
type Config struct {
	// Sessions are this server's sessions, which local targets reach in
	// process.
	Sessions *session.Manager
	// Labels returns what the label routine wrote of a session, nil when
	// nothing.
	Labels func(id string) *event.Label
	// Self returns this machine's tailnet name, empty without Tailscale.
	Self func(ctx context.Context) string
	// Machines lists the tailnet's machines and their servers.
	Machines func(ctx context.Context) ([]server.Machine, error)
	// Tokens authenticate the subscription voice service.
	Tokens realtime.TokenSource
	// Resolve selects credentials and voice on the attachment worker.
	Resolve func() (realtime.TokenSource, string, error)
	// Voice names the voice model's voice; empty for the default.
	Voice string
	// Audio selects native devices or test sources.
	Audio audio.Config
	// UserAgent names ev to the voice service.
	UserAgent string
	// start connects a voice session; tests replace it.
	start func(context.Context, voice.Config) (voiceSession, error)
}

// voiceSession is the part of voice.Session an attachment uses.
type voiceSession interface {
	Update(voice.Update) error
	SetMuted(bool)
	Close() error
	Done() <-chan struct{}
	Err() error
}

// Owner owns the voice of one server: at most one attachment, because
// there is one microphone. Its methods are safe for concurrent use.
type Owner struct {
	cfg Config

	mu      sync.Mutex
	state   voice.State
	current *attachment
	// last is the latest attachment, which may still release the audio
	// devices after it stopped; the next one waits for it.
	last     *attachment
	subs     map[chan any]struct{}
	closed   bool
	finished sync.WaitGroup
}

// New returns an owner with voice off.
func New(cfg Config) *Owner {
	if cfg.start == nil {
		cfg.start = func(ctx context.Context, c voice.Config) (voiceSession, error) {
			return voice.Start(ctx, c)
		}
	}
	return &Owner{
		cfg: cfg,
		state: voice.State{
			Status: voice.StatusOff, Voice: voiceName(cfg.Voice), Source: source(cfg.Audio),
		},
		subs: make(map[chan any]struct{}),
	}
}

// source names what voice hears: test sources replace both devices.
func source(a audio.Config) string {
	if a.Input != "" || a.Output != "" {
		return voice.SourceFile
	}
	return voice.SourceMicrophone
}

func voiceName(name string) string {
	if v, err := realtime.ResolveVoice(cmp.Or(name, realtime.DefaultVoice)); err == nil {
		return v
	}
	return name
}

// State returns the attachment's state.
func (o *Owner) State() voice.State {
	o.mu.Lock()
	defer o.mu.Unlock()
	return o.state
}

// Control starts, stops, mutes, or unmutes voice for client and answers
// the new state. Starting is the user's explicit act: the voice submits
// input as client, so that the client keeps control of the session.
// Starting while voice is live moves it to the new session.
func (o *Owner) Control(client string, c voice.Control) (voice.State, error) {
	switch c.Action {
	case voice.ActionStart:
		return o.start(client, c.Machine, c.Session)
	case voice.ActionStop:
		return o.stop(), nil
	case voice.ActionMute, voice.ActionUnmute:
		return o.mute(c.Action == voice.ActionMute)
	}
	return o.State(), fmt.Errorf("unknown voice action %q; use start, stop, mute, or unmute",
		c.Action)
}

func (o *Owner) start(client, machine, id string) (voice.State, error) {
	if !event.ValidID(id) {
		return o.State(), errors.New("voice needs a session id of 32 lowercase hex characters")
	}
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.closed {
		return o.state, errors.New("the server is stopping")
	}
	if o.current != nil {
		o.current.stop()
	}
	a := newAttachment(o, client, machine, id, o.last)
	o.current, o.last = a, a
	o.setLocked(voice.State{
		Status: voice.StatusConnecting, Machine: machine, Session: id, Since: time.Now(),
	})
	o.finished.Add(1)
	go func() {
		defer o.finished.Done()
		a.run()
	}()
	return o.state, nil
}

func (o *Owner) stop() voice.State {
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.current != nil || o.state.Status == voice.StatusError {
		if o.current != nil {
			o.current.stop()
		}
		o.current = nil
		o.setLocked(voice.State{Status: voice.StatusOff, Since: time.Now()})
	}
	return o.state
}

func (o *Owner) mute(muted bool) (voice.State, error) {
	o.mu.Lock()
	defer o.mu.Unlock()
	a := o.current
	if a == nil || (o.state.Status != voice.StatusLive && o.state.Status != voice.StatusMuted) {
		return o.state, errors.New("voice is not live; start it first")
	}
	a.session.SetMuted(muted)
	next := o.state
	next.Status = voice.StatusLive
	if muted {
		next.Status = voice.StatusMuted
	}
	o.setLocked(next)
	return o.state, nil
}

// Close stops voice and waits until the attachment recorded its end,
// for a server that stops.
func (o *Owner) Close() {
	o.mu.Lock()
	o.closed = true
	o.mu.Unlock()
	o.stop()
	o.finished.Wait()
}

// Subscribe returns a channel of stream frames, the state first, and a
// function that ends the subscription. The channel closes when the
// client falls too far behind.
func (o *Owner) Subscribe() (<-chan any, func()) {
	o.mu.Lock()
	defer o.mu.Unlock()
	ch := make(chan any, subscriberBuffer)
	ch <- voice.StateFrame{Type: voice.FrameState, State: o.state}
	o.subs[ch] = struct{}{}
	return ch, func() {
		o.mu.Lock()
		defer o.mu.Unlock()
		o.dropLocked(ch)
	}
}

func (o *Owner) dropLocked(ch chan any) {
	if _, ok := o.subs[ch]; ok {
		delete(o.subs, ch)
		close(ch)
	}
}

// setLocked changes the state, preserving an omitted voice, and tells every client.
func (o *Owner) setLocked(s voice.State) {
	if s.Voice == "" {
		s.Voice = o.state.Voice
	}
	s.Source = o.state.Source
	if s == o.state {
		return
	}
	o.state = s
	o.broadcastLocked(voice.StateFrame{Type: voice.FrameState, State: s})
}

// broadcastLocked delivers a frame without blocking; a client that cannot
// keep up is dropped.
func (o *Owner) broadcastLocked(frame any) {
	for ch := range o.subs {
		select {
		case ch <- frame:
		default:
			o.dropLocked(ch)
		}
	}
}

// broadcast delivers a frame of attachment a, unless a was replaced.
func (o *Owner) broadcast(a *attachment, frame any) {
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.current == a {
		o.broadcastLocked(frame)
	}
}

// transition moves the state of attachment a, unless a was replaced.
func (o *Owner) transition(a *attachment, change func(*voice.State)) {
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.current != a {
		return
	}
	next := o.state
	change(&next)
	o.setLocked(next)
}

// live makes attachment a live with its voice session, unless a was
// replaced.
func (o *Owner) live(a *attachment, session voiceSession) {
	o.mu.Lock()
	defer o.mu.Unlock()
	a.session = session
	if o.current == a {
		next := o.state
		next.Status, next.Since = voice.StatusLive, time.Now()
		o.setLocked(next)
	}
}

// finish ends attachment a: off when it ended normally, error with the
// reason otherwise.
func (o *Owner) finish(a *attachment, err error) {
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.current != a {
		return
	}
	o.current = nil
	next := voice.State{Status: voice.StatusOff, Since: time.Now()}
	switch {
	case errors.Is(err, ErrSessionClosed):
		next.Error = err.Error()
	case err != nil:
		next.Status, next.Error = voice.StatusError, err.Error()
		next.Machine, next.Session = o.state.Machine, o.state.Session
	}
	o.setLocked(next)
}

// target resolves the session id of machine for client: this machine
// when machine is empty or names it, else a server of the tailnet. It
// returns the machine's name as clients show it.
func (o *Owner) target(ctx context.Context, client, machine, id string) (Target, string, error) {
	self := ""
	if o.cfg.Self != nil {
		self = o.cfg.Self(ctx)
	}
	if machine == "" || strings.EqualFold(machine, self) {
		s, err := o.cfg.Sessions.Get(id)
		if err != nil {
			return nil, "", err
		}
		l := &localLink{s: s, client: client, labels: o.cfg.Labels}
		return newSessionTarget(l, self), self, nil
	}
	if o.cfg.Machines == nil {
		return nil, "", fmt.Errorf("no machine %q: this server serves no tailnet", machine)
	}
	machines, err := o.cfg.Machines(ctx)
	if err != nil {
		return nil, "", fmt.Errorf("cannot list machines: %w", err)
	}
	return remoteTarget(machines, client, machine, id)
}

func remoteTarget(machines []server.Machine, who, machine, id string) (Target, string, error) {
	i := slices.IndexFunc(machines, func(m server.Machine) bool { return m.Named(machine) })
	switch {
	case i < 0:
		return nil, "", fmt.Errorf("no machine %q on the tailnet", machine)
	case !machines[i].Online:
		return nil, "", fmt.Errorf("%s is offline", machines[i].Name)
	case machines[i].URL == "":
		return nil, "", fmt.Errorf(
			"%s runs no ev server of API %d; update ev there to use voice with its sessions",
			machines[i].Name, server.API)
	}
	c, err := client.Remote(machines[i].URL, "", who)
	if err != nil {
		return nil, "", err
	}
	return newSessionTarget(&remoteLink{c: c, id: id}, machines[i].Name), machines[i].Name, nil
}
