package voice

import (
	"context"
	"errors"
	"strings"
	"sync/atomic"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/voice/audio"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

type fakeCall struct {
	events, audio chan realtime.Event
	sent          chan []byte
	appended      chan Update
	closed        atomic.Bool
	epoch         atomic.Uint64
	writeErr      error
	advisoryErr   error
	guidance      chan bool
}

func newCall() *fakeCall {
	return &fakeCall{
		events:   make(chan realtime.Event, 32),
		audio:    make(chan realtime.Event, 8),
		sent:     make(chan []byte, 8),
		appended: make(chan Update, 32),
		guidance: make(chan bool, 32),
	}
}
func (c *fakeCall) AudioEpoch() uint64                 { return c.epoch.Load() }
func (c *fakeCall) Events() <-chan realtime.Event      { return c.events }
func (c *fakeCall) AudioEvents() <-chan realtime.Event { return c.audio }
func (c *fakeCall) SendAudio(ctx context.Context, b []byte) error {
	select {
	case c.sent <- b:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}

func (c *fakeCall) AppendDelegation(ctx context.Context, id, text string) error {
	if c.writeErr != nil {
		return c.writeErr
	}
	select {
	case c.appended <- Update{ID: id, Text: text, Final: true}:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}

func (c *fakeCall) AppendAdvisory(ctx context.Context, text string) error {
	if c.advisoryErr != nil {
		return c.advisoryErr
	}
	return c.AppendDelegation(ctx, "advisory", text)
}

func (c *fakeCall) AppendGuidance(ctx context.Context, text string, prompt bool) error {
	c.guidance <- prompt
	return c.AppendDelegation(ctx, "guidance", text)
}
func (c *fakeCall) Close(context.Context) error { c.closed.Store(true); return nil }

type fakeDevice struct {
	captured chan audio.Chunk
	played   chan audio.Chunk
	closed   atomic.Bool
	failure  chan struct{}
}

func newDevice() *fakeDevice {
	return &fakeDevice{
		captured: make(chan audio.Chunk, 8),
		played:   make(chan audio.Chunk, 8),
		failure:  make(chan struct{}),
	}
}
func (d *fakeDevice) Captured() <-chan audio.Chunk { return d.captured }
func (d *fakeDevice) Play(b audio.Chunk) error     { d.played <- b; return nil }
func (d *fakeDevice) Interrupt()                   {}
func (d *fakeDevice) SetMuted(bool)                {}
func (d *fakeDevice) Close() error                 { d.closed.Store(true); return nil }
func (d *fakeDevice) Failure() <-chan struct{}     { return d.failure }
func (d *fakeDevice) Err() error                   { return errors.New("device failed") }
func launch(t *testing.T, c *fakeCall, d *fakeDevice, cfg Config) *Session {
	t.Helper()
	s, err := start(
		context.Background(),
		cfg,
		func(context.Context) (call, error) { return c, nil },
		func() (audio.Device, error) { return d, nil },
	)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = s.Close() })
	return s
}

func update(t *testing.T, s *Session, u Update) {
	t.Helper()
	if err := s.Update(u); err != nil {
		t.Fatal(err)
	}
}

func take[T any](t *testing.T, ch <-chan T) T {
	t.Helper()
	select {
	case v := <-ch:
		return v
	case <-time.After(3 * time.Second):
		t.Fatal("timed out")
		var zero T
		return zero
	}
}

func TestConversationContinuesDuringRootWork(t *testing.T) {
	c, d := newCall(), newDevice()
	requests := make(chan Request, 8)
	transcripts := make(chan string, 8)
	s := launch(
		t,
		c,
		d,
		Config{
			Context:    "prior context",
			Submit:     func(r Request) error { requests <- r; return nil },
			Transcript: func(_, text string, _ bool) { transcripts <- text },
		},
	)
	c.events <- realtime.Event{Role: "user", Text: "fix it", Final: true, TranscriptID: "one"}
	c.events <- realtime.Event{Type: realtime.EventDelegationCreated, DelegationID: "request", Prompt: "model wording"}
	r := take(t, requests)
	if r.HumanText != "fix it" || !strings.Contains(r.Text, "model wording") {
		t.Fatal(r)
	}
	c.events <- realtime.Event{Type: realtime.EventDelegationCreated, DelegationID: "request", Prompt: "duplicate"}
	c.events <- realtime.Event{Role: "assistant", Text: "we can discuss meanwhile", Final: true}
	d.captured <- audio.Chunk{Data: []byte{1, 2}}
	c.audio <- realtime.Event{Audio: []byte{3, 4}}
	take(t, c.sent)
	take(t, d.played)
	take(t, transcripts)
	take(t, transcripts)
	if len(requests) != 0 {
		t.Fatal("duplicate delegation")
	}
	if err := s.Update(Update{ID: r.ID, Text: "done", Final: true}); err != nil {
		t.Fatal(err)
	}
	if u := take(t, c.appended); u.Text != "done" {
		t.Fatal(u)
	}
	if err := s.Close(); err != nil {
		t.Fatal(err)
	}
	if !c.closed.Load() || !d.closed.Load() || !strings.Contains(s.Context(), "user: fix it") {
		t.Fatal("cleanup or context missing")
	}
}

func TestFailuresJoinAndRelease(t *testing.T) {
	for _, mode := range []string{"device", "writer"} {
		t.Run(mode, func(t *testing.T) {
			c, d := newCall(), newDevice()
			if mode == "writer" {
				c.writeErr = errors.New("writer failed")
			}
			reported := make(chan error, 1)
			s := launch(t, c, d, Config{Report: func(err error) { reported <- err }})
			if mode == "device" {
				close(d.failure)
			} else {
				update(t, s, Update{ID: "id", Text: "done", Final: true})
			}
			take(t, s.Done())
			if s.Err() == nil || !c.closed.Load() || !d.closed.Load() {
				t.Fatal("failure did not release resources")
			}
			if err := take(t, reported); err == nil {
				t.Fatal("missing reported error")
			}
		})
	}
}

func TestOpenFailureClosesCall(t *testing.T) {
	c := newCall()
	_, err := start(
		context.Background(),
		Config{},
		func(context.Context) (call, error) { return c, nil },
		func() (audio.Device, error) { return nil, errors.New("open failed") },
	)
	if err == nil || !c.closed.Load() {
		t.Fatal("startup leaked call")
	}
}

func TestCancelJoinsWithoutReporting(t *testing.T) {
	c, d := newCall(), newDevice()
	reported := make(chan error, 1)
	s := launch(t, c, d, Config{Report: func(e error) { reported <- e }})
	s.Cancel()
	take(t, s.Done())
	if s.Err() != nil || len(reported) != 0 {
		t.Fatal("normal cancellation reported")
	}
}

func TestFinalOverflowCancelsExplicitly(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	s := &Session{ctx: ctx, cancel: cancel, wake: make(chan struct{}, 1)}
	for i := 0; i < 64; i++ {
		s.pending = append(s.pending, Update{ID: string(rune(i + 1)), Final: true})
	}
	if err := s.Update(
		Update{ID: "overflow", Text: "final", Final: true},
	); !errors.Is(
		err,
		ErrQueueFull,
	) {
		t.Fatal(err)
	}
	if ctx.Err() == nil || !errors.Is(s.Err(), ErrQueueFull) {
		t.Fatal("overflow silently lost")
	}
}

func TestCorrectionRetainsRequestID(t *testing.T) {
	c, d := newCall(), newDevice()
	requests := make(chan Request, 8)
	s := launch(t, c, d, Config{Submit: func(r Request) error { requests <- r; return nil }})
	c.events <- realtime.Event{Role: "user", Text: "fix teh"}
	c.events <- realtime.Event{Type: realtime.EventDelegationCreated, DelegationID: "same", Prompt: "fix it"}
	take(t, requests)
	c.events <- realtime.Event{Role: "user", Text: "fix the bug", Final: true, TranscriptID: "turn"}
	r := take(t, requests)
	if r.ID != "same" || r.Revision != 2 || !r.Correction || r.HumanText != "fix the bug" ||
		!strings.Contains(r.Text, "do not repeat completed work") {
		t.Fatal(r)
	}
	if err := s.Close(); err != nil {
		t.Fatal(err)
	}
}

func TestWriterRoutingAndBounds(t *testing.T) {
	c, d := newCall(), newDevice()
	s := launch(t, c, d, Config{Context: "quiet"})
	update(t, s, Update{Text: "Outcome: fixed\n" + strings.Repeat("界", 4000), Final: true})
	u := take(t, c.appended)
	if u.ID != "guidance" || !take(t, c.guidance) || !strings.HasPrefix(u.Text, "Outcome: fixed") ||
		!strings.HasSuffix(u.Text, "[remaining text omitted]") ||
		len(u.Text) > 8192 ||
		!utf8.ValidString(u.Text) {
		t.Fatal(u)
	}
	update(t, s, Update{Text: strings.Repeat("界", 500)})
	u = take(t, c.appended)
	if u.ID != "advisory" || len(u.Text) > 500 || !utf8.ValidString(u.Text) {
		t.Fatal(u)
	}
}

func TestAdvisoryBusyIsBenign(t *testing.T) {
	c, d := newCall(), newDevice()
	c.advisoryErr = realtime.ErrAdvisoryWriterBusy
	s := launch(t, c, d, Config{})
	update(t, s, Update{ID: "progress", Text: "working"})
	// a final on the same writer is a barrier after the best-effort progress.
	update(t, s, Update{ID: "result", Text: "done", Final: true})
	take(t, c.appended)
	if s.Err() != nil {
		t.Fatal(s.Err())
	}
}

func TestCorrectionAfterCompletionDoesNotSubmit(t *testing.T) {
	c, d := newCall(), newDevice()
	requests := make(chan Request, 8)
	transcripts := make(chan string, 8)
	s := launch(
		t,
		c,
		d,
		Config{
			Submit:     func(r Request) error { requests <- r; return nil },
			Transcript: func(_, text string, _ bool) { transcripts <- text },
		},
	)
	c.events <- realtime.Event{Role: "user", Text: "fix teh"}
	c.events <- realtime.Event{Type: realtime.EventDelegationCreated, DelegationID: "same", Prompt: "fix"}
	r := take(t, requests)
	update(t, s, Update{ID: r.ID, Revision: r.Revision, Text: "done", Final: true})
	take(t, c.appended)
	c.events <- realtime.Event{Role: "user", Text: "fix the bug", Final: true, TranscriptID: "turn"}
	take(t, transcripts)
	take(t, transcripts)
	// Close joins event handling, including its correction decision.
	if err := s.Close(); err != nil {
		t.Fatal(err)
	}
	if len(requests) != 0 || !strings.Contains(s.Context(), "fix the bug") {
		t.Fatal("completed correction reexecuted or context lost")
	}
}

func TestStaleRevisionIgnored(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	s := &Session{
		ctx:      ctx,
		cancel:   cancel,
		wake:     make(chan struct{}, 1),
		requests: map[string]requestState{"same": {revision: 2}},
	}
	update(t, s, Update{ID: "same", Revision: 1, Text: "stale", Final: true})
	if len(s.pending) != 0 || s.requests["same"].completed {
		t.Fatal("stale final accepted")
	}
	update(t, s, Update{ID: "same", Revision: 2, Text: "latest", Final: true})
	if len(s.pending) != 1 || !s.requests["same"].completed {
		t.Fatal("latest final missing")
	}
}

func TestTypedFinalsAreNotCoalesced(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	s := &Session{ctx: ctx, cancel: cancel, wake: make(chan struct{}, 1)}
	update(t, s, Update{Text: "one", Final: true})
	update(t, s, Update{Text: "two", Final: true})
	if len(s.pending) != 2 {
		t.Fatal("typed finals coalesced")
	}
}

func TestBargeInRejectsReceivedAndBufferedAudio(t *testing.T) {
	c, d := newCall(), newDevice()
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	s := &Session{ctx: ctx, call: c, device: d}
	c.audio <- realtime.Event{Audio: []byte{1, 0}, AudioEpoch: 0}
	c.audio <- realtime.Event{Audio: []byte{2, 0}, AudioEpoch: 0}
	received, release, joined := make(chan struct{}), make(chan struct{}), make(chan struct{})
	go func() {
		defer close(joined)
		old := <-c.audio
		close(received)
		<-release
		if err := s.playFrame(old); err != nil {
			panic(err)
		}
		s.playback()
	}()
	take(t, received)
	// the old PCM is already received, but has not entered device.Play.
	c.epoch.Add(1)
	s.interruptPlayback(1)
	close(release)
	c.audio <- realtime.Event{Audio: []byte{3, 0}, AudioEpoch: 1}
	got := take(t, d.played)
	if got.Data[0] != 3 {
		t.Fatal("pre-interrupt PCM played after interruption", got.Data)
	}
	cancel()
	take(t, joined)
	if len(d.played) != 0 {
		t.Fatal("stale buffered frame played")
	}
}

func TestTranscriptFinalReplacesDelta(t *testing.T) {
	var tr transcript
	seq := tr.add(realtime.Event{Role: "user", Text: "fix teh"})
	if tr.add(
		realtime.Event{Role: "user", Text: "fix the bug", Final: true, TranscriptID: "turn"},
	) != seq {
		t.Fatal("final did not associate")
	}
	if tr.human() != "fix the bug" || strings.Count(tr.snapshot(), "user:") != 1 {
		t.Fatal(tr.snapshot())
	}
	if len(tr.prompt(strings.Repeat("<&", 10000))) > 9000 {
		t.Fatal("unbounded prompt")
	}
}
