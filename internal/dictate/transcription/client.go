// Package transcription streams mono PCM16 audio to subscription dictation.
package transcription

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"net/http"
	"net/url"
	"strings"
	"sync/atomic"
	"time"

	"golang.org/x/net/websocket"
)

// MaxRecordingDuration bounds captured audio, excluding startup and finalization.
const MaxRecordingDuration = 5 * time.Minute

const (
	endpoint     = "wss://chatgpt.com/backend-api/dictation/stream?dictation_surface=work"
	maxMessage   = 1 << 20
	sessionLimit = MaxRecordingDuration + 30*time.Second
)

// Audio contains signed little-endian mono PCM16. Frames must retain one rate.
// The producer must not modify PCM after sending it.
type Audio struct {
	PCM        []byte
	SampleRate int
}

// Credentials identifies a ChatGPT subscription. Tokens must never be logged.
type Credentials struct {
	Token     string
	AccountID string
}

// TokenSource supplies subscription credentials without exposing their storage.
// Stream requests credentials once and never retries or replays audio.
type TokenSource interface {
	Credentials(ctx context.Context, force bool) (Credentials, error)
}

// Client authenticates with the same subscription credentials as Codex.
// Websocket connections do not use HTTP redirects, cookies, or RoundTripper
// implementations.
type Client struct {
	Auth TokenSource
	// Endpoint replaces the service with a loopback ws:// or wss:// URL,
	// for tests; any other address is refused.
	Endpoint string
}

// Stream starts on the first audio frame and finishes when audio closes and the
// server confirms closure and final transcripts. On failure, text is recovery
// text only. A successful empty result means no recognized speech. The preview
// callback runs serially and must return promptly.
func (c *Client) Stream(
	ctx context.Context,
	audio <-chan Audio,
	preview func(string),
) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, sessionLimit)
	defer cancel()
	first, ok, err := nextAudio(ctx, audio)
	if err != nil || !ok {
		return "", err
	}
	// pace audio from its capture, not from the end of startup: what was
	// recorded while connecting goes out at once instead of lagging.
	began := time.Now()
	if err = validate(first, first.SampleRate); err != nil {
		return "", err
	}
	conn, err := c.connect(ctx)
	if err != nil {
		return "", err
	}
	defer closeConnection(conn)
	deadline, _ := ctx.Deadline()
	_ = conn.SetDeadline(deadline)
	stop := closeOnCancel(ctx, conn)
	defer stop()
	initial, err := startSession(ctx, conn, first.SampleRate)
	if err != nil {
		return "", err
	}
	_ = conn.SetDeadline(deadline)
	return runSession(ctx, conn, first, began, audio, initial, preview)
}

func closeOnCancel(ctx context.Context, conn *websocket.Conn) func() bool {
	return context.AfterFunc(ctx, func() { closeConnection(conn) })
}

func closeConnection(conn *websocket.Conn) {
	// websocket.Close writes a close frame before closing the transport. expire
	// both directions first so backpressure cannot block cleanup or cancellation.
	_ = conn.SetDeadline(time.Now())
	_ = conn.Close()
}

func nextAudio(ctx context.Context, audio <-chan Audio) (Audio, bool, error) {
	select {
	case <-ctx.Done():
		return Audio{}, false, ctx.Err()
	case f, ok := <-audio:
		return f, ok, nil
	}
}

func (c *Client) address() (string, error) {
	if c.Endpoint == "" {
		return endpoint, nil
	}
	u, err := url.Parse(c.Endpoint)
	if err != nil || u.User != nil || (u.Scheme != "ws" && u.Scheme != "wss") ||
		!loopback(u.Hostname()) {
		return "", errors.New("invalid dictation test endpoint")
	}
	return c.Endpoint, nil
}

func (c *Client) connect(ctx context.Context) (*websocket.Conn, error) {
	ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	address, err := c.address()
	if err != nil {
		return nil, err
	}
	if c.Auth == nil {
		return nil, errors.New("dictation requires Codex login")
	}
	credentials, err := c.Auth.Credentials(ctx, false)
	if err != nil {
		return nil, safe(ctx, "dictation authentication failed; run codex login")
	}
	if credentials.Token == "" || credentials.AccountID == "" {
		return nil, errors.New("dictation requires complete Codex credentials; run codex login")
	}
	cfg, err := websocket.NewConfig(address, "https://chatgpt.com")
	if err != nil {
		return nil, errors.New("invalid dictation endpoint")
	}
	// the desktop protocol uses subscription bearer auth and both subprotocols.
	cfg.Protocol = []string{"chatgpt-dictation", "codex-desktop"}
	cfg.Header = subscriptionHeaders(credentials)
	conn, err := cfg.DialContext(ctx)
	if err != nil {
		return nil, safe(ctx, "dictation could not connect; check the network and try again")
	}
	conn.MaxPayloadBytes = maxMessage
	return conn, nil
}

func subscriptionHeaders(credentials Credentials) http.Header {
	h := make(http.Header)
	h.Set("Authorization", "Bearer "+credentials.Token)
	h.Set("ChatGPT-Account-ID", credentials.AccountID)
	h.Set("User-Agent", "cirocosta/ev/dictation")
	h.Set("originator", "ev")
	h.Set("Accept-Language", "en-US")
	h.Set("OAI-Product-Sku", "CODEX")
	return h
}

func startSession(ctx context.Context, conn *websocket.Conn, rate int) (event, error) {
	var data [16]byte
	_, _ = rand.Read(data[:]) // Read always fills data and never returns an error.
	id := hex.EncodeToString(data[:])
	config := map[string]any{
		"language":                  "en",
		"input_audio_format":        "pcm16",
		"sample_rate_hz":            rate,
		"num_channels":              1,
		"max_buffer_size_bytes":     4194304,
		"max_utterance_duration_ms": 30000,
		"session_ttl_ms":            sessionLimit.Milliseconds(),
		"provider_mode":             "streaming_sse",
		"transcript_delivery_mode":  "segment",
		"vad": map[string]any{
			"type":                "server_vad",
			"threshold":           0.5,
			"prefix_padding_ms":   300,
			"silence_duration_ms": 500,
		},
	}
	start := map[string]any{
		"type":                 "session.start",
		"dictation_session_id": id,
		"attempt_id":           id,
		"config":               config,
	}
	_ = conn.SetDeadline(phaseDeadline(ctx, 10*time.Second))
	if err := websocket.JSON.Send(conn, start); err != nil {
		return event{}, safe(ctx, "dictation startup send failed")
	}
	var initial event
	if err := websocket.JSON.Receive(
		conn,
		&initial,
	); err != nil ||
		initial.Type != "session.started" {
		return event{}, safe(ctx, "dictation session did not start")
	}
	return initial, nil
}

type sender struct {
	done    chan struct{}
	err     error
	closing atomic.Bool
}

func launchSender(
	ctx context.Context,
	conn *websocket.Conn,
	first Audio,
	began time.Time,
	audio <-chan Audio,
) *sender {
	s := &sender{done: make(chan struct{})}
	go func() {
		s.err = sendAudio(ctx, conn, first, began, audio, &s.closing)
		close(s.done)
		if s.err != nil {
			closeConnection(conn)
		}
	}()
	return s
}

func runSession(
	ctx context.Context,
	conn *websocket.Conn,
	first Audio,
	began time.Time,
	audio <-chan Audio,
	initial event,
	preview func(string),
) (text string, err error) {
	states := transcripts{}
	if _, err = states.apply(initial); err != nil {
		return "", err
	}
	ctx, cancel := context.WithCancel(ctx)
	s := launchSender(ctx, conn, first, began, audio)
	defer func() {
		cancel()
		closeConnection(conn)
		<-s.done
		if err == nil && s.err != nil {
			err = s.err
		}
		text = states.text()
	}()
	err = receiveEvents(ctx, conn, &states, s, preview)
	return "", err
}

func receiveEvents(
	ctx context.Context,
	conn *websocket.Conn,
	states *transcripts,
	s *sender,
	preview func(string),
) error {
	for count := 0; count < 10000; count++ {
		var ev event
		if err := websocket.JSON.Receive(conn, &ev); err != nil {
			return receiveError(ctx, s)
		}
		if err := applyEvent(states, ev, preview); err != nil {
			return err
		}
		if ev.closed() {
			return confirmClosed(ctx, states, s)
		}
	}
	return errors.New("dictation event limit exceeded")
}

func receiveError(ctx context.Context, s *sender) error {
	select {
	case <-s.done:
		if s.err != nil {
			return s.err
		}
	default:
	}
	return safe(ctx, "dictation ended before confirmed finalization")
}

func applyEvent(states *transcripts, ev event, preview func(string)) error {
	changed, err := states.apply(ev)
	if err != nil {
		return err
	}
	if changed && preview != nil {
		preview(states.text())
	}
	if ev.Type == "session.error" || ev.Type == "transcript.failed" {
		return errors.New("dictation service rejected transcription")
	}
	return nil
}

func (e event) closed() bool { return e.Session != nil && e.Session.Status == "closed" }

func confirmClosed(ctx context.Context, states *transcripts, s *sender) error {
	if !s.closing.Load() {
		return errors.New("dictation closed before audio completed")
	}
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-s.done:
	}
	if s.err != nil {
		return s.err
	}
	if !states.complete() {
		return errors.New("dictation closed with incomplete transcript")
	}
	return nil
}

func loopback(host string) bool { return host == "127.0.0.1" || host == "::1" }
func safe(ctx context.Context, message string) error {
	if ctx.Err() != nil {
		return ctx.Err()
	}
	if deadline, ok := ctx.Deadline(); ok && !time.Now().Before(deadline) {
		return context.DeadlineExceeded
	}
	return errors.New(message)
}

func validate(f Audio, rate int) error {
	if rate < 8000 || rate > 48000 || f.SampleRate != rate || len(f.PCM)%2 != 0 ||
		len(f.PCM) > rate*2 {
		return errors.New(
			"invalid dictation audio frame (mono PCM16, 8-48 kHz, at most one second required)",
		)
	}
	return nil
}

type audioSender struct {
	ctx           context.Context
	conn          *websocket.Conn
	rate, samples int
	start         time.Time
}

func sendAudio(
	ctx context.Context,
	conn *websocket.Conn,
	first Audio,
	began time.Time,
	audio <-chan Audio,
	closing *atomic.Bool,
) error {
	s := audioSender{ctx: ctx, conn: conn, rate: first.SampleRate, start: began}
	frame := first
	for {
		if err := s.frame(frame); err != nil {
			return err
		}
		next, ok, err := nextAudio(ctx, audio)
		if err != nil {
			return err
		}
		if !ok {
			return s.close(closing)
		}
		frame = next
	}
}

func (s *audioSender) frame(frame Audio) error {
	if err := validate(frame, s.rate); err != nil {
		return err
	}
	if s.samples+len(frame.PCM)/2 > s.rate*int(MaxRecordingDuration/time.Second) {
		return errors.New("dictation recording exceeds 5 minutes")
	}
	for offset := 0; offset < len(frame.PCM); {
		if err := s.wait(); err != nil {
			return err
		}
		end := min(offset+s.rate/10*2, len(frame.PCM))
		msg := map[string]string{
			"type":  "audio.append",
			"audio": base64.StdEncoding.EncodeToString(frame.PCM[offset:end]),
		}
		if err := websocket.JSON.Send(s.conn, msg); err != nil {
			return safe(s.ctx, "dictation audio send failed")
		}
		s.samples += (end - offset) / 2
		offset = end
	}
	return nil
}

func (s *audioSender) wait() error {
	timer := time.NewTimer(
		time.Until(s.start.Add(time.Duration(s.samples) * time.Second / time.Duration(s.rate))),
	)
	defer timer.Stop()
	select {
	case <-s.ctx.Done():
		return s.ctx.Err()
	case <-timer.C:
		return nil
	}
}

func (s *audioSender) close(closing *atomic.Bool) error {
	if err := s.wait(); err != nil {
		return err
	}
	// session.close ends input, not transcription: finals precede closed status.
	_ = s.conn.SetDeadline(phaseDeadline(s.ctx, 15*time.Second))
	closing.Store(true)
	if err := websocket.JSON.Send(s.conn, map[string]string{"type": "session.close"}); err != nil {
		return safe(s.ctx, "dictation close send failed")
	}
	return nil
}

// phaseDeadline may shorten the session deadline, but never extend it.
func phaseDeadline(ctx context.Context, limit time.Duration) time.Time {
	deadline := time.Now().Add(limit)
	if parent, ok := ctx.Deadline(); ok && parent.Before(deadline) {
		return parent
	}
	return deadline
}

type event struct {
	Type      string `json:"type"`
	Sequence  int    `json:"sequence_no"`
	Utterance string `json:"utterance_id"`
	Revision  int    `json:"revision"`
	Text      string `json:"text"`
	Session   *struct {
		Status string `json:"status"`
	} `json:"session"`
}
type utterance struct {
	text     string
	revision int
	final    bool
}
type transcripts struct {
	order           []string
	states          map[string]utterance
	sequence, bytes int
}

func (t *transcripts) apply(e event) (bool, error) {
	if e.Sequence <= t.sequence {
		return false, errors.New("non-increasing dictation event sequence")
	}
	t.sequence = e.Sequence
	switch e.Type {
	case "speech.started", "transcript.segment", "transcript.final":
		return t.applyUtterance(e)
	default:
		return false, nil
	}
}

func (t *transcripts) lookup(id string) (utterance, error) {
	if id == "" {
		return utterance{}, errors.New("dictation event lacks utterance ID")
	}
	// bound retained identifiers independently of transcript text and frame size.
	if len(id) > 256 {
		return utterance{}, errors.New("dictation utterance ID exceeds 256 bytes")
	}
	if t.states == nil {
		t.states = make(map[string]utterance)
	}
	if old, ok := t.states[id]; ok {
		return old, nil
	}
	if len(t.order) >= 1000 {
		return utterance{}, errors.New("dictation utterance limit exceeded")
	}
	old := utterance{revision: -1}
	t.order = append(t.order, id)
	t.states[id] = old
	return old, nil
}

func (t *transcripts) applyUtterance(e event) (bool, error) {
	old, err := t.lookup(e.Utterance)
	if err != nil {
		return false, err
	}
	if e.Type == "speech.started" {
		return false, nil
	}
	if e.Revision < 0 {
		return false, errors.New("invalid dictation revision")
	}
	if stale(e, old) {
		return false, nil
	}
	size := t.bytes + len(e.Text) - len(old.text)
	if size > maxMessage {
		return false, errors.New("dictation transcript limit exceeded")
	}
	t.bytes = size
	t.states[e.Utterance] = utterance{e.Text, e.Revision, e.Type == "transcript.final"}
	return true, nil
}

func stale(e event, old utterance) bool {
	return e.Revision < old.revision || old.final && e.Type != "transcript.final"
}

func (t *transcripts) text() string {
	parts := make([]string, 0, len(t.order))
	for _, id := range t.order {
		if text := strings.TrimSpace(t.states[id].text); text != "" {
			parts = append(parts, text)
		}
	}
	return strings.Join(parts, " ")
}

func (t *transcripts) complete() bool {
	// silence can emit speech.started with no transcript at all. only recognize
	// this as no-speech after explicit server closure; never promote partial text.
	if t.text() == "" {
		return true
	}
	for _, s := range t.states {
		if !s.final {
			return false
		}
	}
	return true
}
