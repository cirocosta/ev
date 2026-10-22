package attach

import (
	"context"
	"errors"
	"fmt"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/voice"
)

// recordTimeout bounds one voice event write, so that a slow or gone
// target cannot hold the attachment.
const recordTimeout = 5 * time.Second

// attachment is one voice conversation with one target. Its goroutine
// owns the target and the voice session; callbacks of the voice session
// hand work to it through channels and never block.
type attachment struct {
	owner   *Owner
	client  string
	machine string
	id      string
	ctx     context.Context
	cancel  context.CancelFunc
	// session is set under the owner's lock before the state turns live.
	session voiceSession

	requests chan voice.Request
	lines    chan event.Voice
	partials partials
	// said is the person's line last recorded, so the final line the
	// service sends after its request is not recorded twice. Only the
	// run loop touches it.
	said string
	// previous is the attachment this one replaced, which must release
	// the audio devices first; done closes when this one ended.
	previous *attachment
	done     chan struct{}
}

func newAttachment(o *Owner, client, machine, id string, previous *attachment) *attachment {
	ctx, cancel := context.WithCancel(context.Background())
	return &attachment{
		owner: o, client: client, machine: machine, id: id, ctx: ctx, cancel: cancel,
		requests: make(chan voice.Request, 64),
		lines:    make(chan event.Voice, 64),
		previous: previous,
		done:     make(chan struct{}),
	}
}

func (a *attachment) stop() { a.cancel() }

// run connects, talks until the voice ends, the target goes away, or
// the attachment stops, and records the end.
func (a *attachment) run() {
	defer close(a.done)
	if a.previous != nil {
		<-a.previous.done
		a.previous = nil
	}
	t, machine, err := a.owner.target(a.ctx, a.client, a.machine, a.id)
	if err != nil {
		a.owner.finish(a, err)
		return
	}
	defer func() { _ = t.Close() }()
	a.owner.transition(a, func(s *voice.State) { s.Machine = machine })
	session, err := a.connect(t, machine)
	if err != nil {
		a.owner.finish(a, err)
		return
	}
	a.record(t, event.Voice{Action: event.VoiceStart})
	a.owner.live(a, session)
	err = a.talk(t, session)
	err = errors.Join(err, session.Close())
	if a.ctx.Err() != nil {
		err = nil
	}
	// one deadline for the last writes, so that a gone target cannot hold
	// a stopping server.
	ctx, cancel := context.WithTimeout(context.Background(), recordTimeout)
	defer cancel()
	a.drainLines(ctx, t)
	_ = t.Record(ctx, event.Voice{Action: event.VoiceEnd})
	a.owner.finish(a, err)
}

// connect starts the voice session with the target's handoff.
func (a *attachment) connect(t Target, machine string) (voiceSession, error) {
	memory, err := t.Handoff(a.ctx)
	if err != nil {
		return nil, err
	}
	cfg := a.owner.cfg
	if cfg.Resolve != nil {
		cfg.Tokens, cfg.Voice, err = cfg.Resolve()
		if err != nil {
			return nil, err
		}
	}
	if err := a.ctx.Err(); err != nil {
		return nil, err
	}
	a.owner.transition(a, func(s *voice.State) { s.Voice = voiceName(cfg.Voice) })
	return cfg.start(a.ctx, voice.Config{
		Auth:         cfg.Tokens,
		Voice:        cfg.Voice,
		Context:      memory,
		Instructions: instructions(a.id, machine),
		Submit:       a.submit,
		Transcript:   a.transcript,
		Level: func(mic, out float64) {
			a.owner.broadcast(a, voice.LevelFrame{Type: voice.FrameLevel, Mic: mic, Out: out})
		},
		Audio:     cfg.Audio,
		UserAgent: cfg.UserAgent,
	})
}

func instructions(id, machine string) string {
	where := "this machine"
	if machine != "" {
		where = machine
	}
	return fmt.Sprintf(
		"You are ev's conversational voice frontend. The coding session is %s on %s. "+
			"Delegate repository, filesystem, shell and coding requests to the client. Discuss intent "+
			"and tradeoffs directly, but use session results for repository facts. Session work does "+
			"not block conversation. An accepted request is not completed work. Never invent tool "+
			"results or human approval, and never delegate a session result back as a new request. "+
			"Spoken interruptions do not cancel coding work. Tool approvals must be given in ev's "+
			"terminal or ev-view, never by voice. Keep spoken replies concise.",
		event.Short(id),
		where,
	)
}

// talk relays requests to the target and its updates back to the voice
// session, and records final transcript lines.
func (a *attachment) talk(t Target, session voiceSession) error {
	updates := t.Updates()
	for {
		select {
		case <-a.ctx.Done():
			return nil
		case <-session.Done():
			return session.Err()
		case r := <-a.requests:
			a.send(t, session, r)
		case v := <-a.lines:
			a.record(t, v)
		case u, ok := <-updates:
			if !ok {
				return cmpErr(t.Err(), errors.New("lost the session's events"))
			}
			a.relay(session, u)
		}
	}
}

func cmpErr(err, fallback error) error {
	if err == nil || errors.Is(err, context.Canceled) {
		return fallback
	}
	return err
}

// send submits a request; a refusal goes back to the voice model as the
// request's result.
func (a *attachment) send(t Target, session voiceSession, r voice.Request) {
	// the log reads in order: what was said, then the turn it started,
	// though the service often hands the request over first.
	ctx, cancel := context.WithTimeout(context.Background(), recordTimeout)
	defer cancel()
	a.drainLines(ctx, t)
	if human := strings.TrimSpace(r.HumanText); human != "" && human != a.said {
		a.recordIn(
			ctx,
			t,
			event.Voice{Action: event.VoiceUtterance, Role: event.VoiceUser, Text: human},
		)
	}
	input, err := t.Submit(a.ctx, r)
	if err != nil {
		a.request(r.ID, input, r.HumanText, voice.RequestFailed, r.Revision)
		_ = session.Update(voice.Update{
			ID: r.ID, Revision: r.Revision, Final: true,
			Text: "The session did not accept the request: " + err.Error() +
				". Do not claim it was done.",
		})
		return
	}
	a.request(r.ID, input, r.HumanText, voice.RequestSent, r.Revision)
}

func (a *attachment) relay(session voiceSession, u Update) {
	if u.Status != "" {
		a.request(u.ID, u.Input, "", u.Status, u.Revision)
	}
	_ = session.Update(u.Update)
}

func (a *attachment) request(id, input, text, status string, revision uint64) {
	a.owner.broadcast(a, voice.RequestFrame{
		Type: voice.FrameRequest, ID: id, Input: input, Text: text, Status: status,
		Revision: revision,
	})
}

// submit admits a request from the voice session without waiting.
func (a *attachment) submit(r voice.Request) error {
	select {
	case a.requests <- r:
		return nil
	case <-a.ctx.Done():
		return a.ctx.Err()
	default:
		return errors.New("too many voice requests wait for the session")
	}
}

// transcript streams a line to clients and queues final lines for the
// target's log, dropping them rather than blocking.
func (a *attachment) transcript(role, text string, final bool) {
	frame := a.partials.add(role, text, final)
	a.owner.broadcast(a, frame)
	if !final || frame.Text == "" {
		return
	}
	select {
	case a.lines <- event.Voice{Action: event.VoiceUtterance, Role: role, Text: frame.Text}:
	default:
	}
}

// drainLines records the final lines already queued.
func (a *attachment) drainLines(ctx context.Context, t Target) {
	for {
		select {
		case v := <-a.lines:
			a.recordIn(ctx, t, v)
		default:
			return
		}
	}
}

func (a *attachment) record(t Target, v event.Voice) {
	ctx, cancel := context.WithTimeout(context.Background(), recordTimeout)
	defer cancel()
	a.recordIn(ctx, t, v)
}

// recordIn appends a line to the target's log, once.
func (a *attachment) recordIn(ctx context.Context, t Target, v event.Voice) {
	if v.Role == event.VoiceUser {
		text := strings.TrimSpace(v.Text)
		if text == a.said {
			return
		}
		a.said = text
	}
	_ = t.Record(ctx, v)
}

// partials gives each spoken line an id: deltas of a role accumulate
// under one id until its final text replaces them.
type partials struct {
	mu   sync.Mutex
	next int
	open map[string]*voice.TranscriptFrame
}

func (p *partials) add(role, text string, final bool) voice.TranscriptFrame {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.open == nil {
		p.open = make(map[string]*voice.TranscriptFrame)
	}
	line := p.open[role]
	if line == nil {
		p.next++
		line = &voice.TranscriptFrame{
			Type: voice.FrameTranscript, ID: "t" + strconv.Itoa(p.next), Role: role,
		}
		p.open[role] = line
	}
	if final {
		line.Text, line.Final = text, true
		delete(p.open, role)
	} else {
		line.Text += text
	}
	return *line
}
