package realtime

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"

	"github.com/gorilla/websocket"
	"github.com/pion/webrtc/v4"
	"github.com/pion/webrtc/v4/pkg/media"
)

const (
	pcmFrameSamples     = 480
	pcmFrameBytes       = 960
	maxOpusFrameSamples = 2880
	maxOpusPacketBytes  = 4000
)

// ErrAdvisoryWriterBusy reports that another sideband write owns admission.
var (
	ErrAdvisoryWriterBusy = errors.New("realtime advisory writer is busy")
	errSessionClosed      = errors.New("realtime session is closed")
)

// Session owns the peer, codecs, sideband, and all transport workers. Events and
// AudioEvents close only after its workers stop. Call Close when finished.
type Session struct {
	pc           *webrtc.PeerConnection
	ws           *websocket.Conn
	track        *webrtc.TrackLocalStaticSample
	encoder      audioEncoder
	events       chan Event
	audioEvents  chan Event
	audioEpoch   atomic.Uint64
	done         chan struct{}
	joined       chan struct{}
	finalized    chan struct{}
	mediaReady   chan struct{}
	controlReady chan struct{}
	readyError   chan error
	trace        func(json.RawMessage)
	workers      sync.WaitGroup
	mu           sync.Mutex
	closed       bool
	writer       chan struct{}
	closeOnce    sync.Once
	controlOnce  sync.Once
	mediaOnce    sync.Once
	finalOnce    sync.Once
}

// Connect bounds startup to 30 seconds; ctx does not own the returned session.
func Connect(
	ctx context.Context,
	client *http.Client,
	auth TokenSource,
	cfg Config,
) (*Session, error) {
	cfg = cfg.normalized()
	if err := cfg.validate(); err != nil {
		return nil, err
	}
	voice, err := ResolveVoice(cfg.Voice)
	if err != nil {
		return nil, err
	}
	cfg.Voice = voice
	if auth == nil {
		return nil, errors.New("realtime token source is required")
	}
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	s, err := newSession(cfg.Trace)
	if err != nil {
		return nil, err
	}
	if err = s.setupMedia(); err == nil {
		err = s.negotiate(ctx, client, auth, cfg)
	}
	if err == nil {
		err = s.waitReady(ctx)
	}
	if err != nil {
		_ = s.Close(context.Background())
		return nil, err
	}
	return s, nil
}

func newSession(trace func(json.RawMessage)) (*Session, error) {
	pc, err := webrtc.NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		return nil, err
	}
	return &Session{
		pc:           pc,
		events:       make(chan Event, 128),
		audioEvents:  make(chan Event, 16),
		done:         make(chan struct{}),
		joined:       make(chan struct{}),
		finalized:    make(chan struct{}),
		mediaReady:   make(chan struct{}),
		controlReady: make(chan struct{}),
		readyError:   make(chan error, 1),
		writer:       make(chan struct{}, 1),
		trace:        trace,
	}, nil
}

func (s *Session) setupMedia() error {
	var err error
	s.encoder, err = newAudioEncoder()
	if err != nil {
		return err
	}
	s.track, err = webrtc.NewTrackLocalStaticSample(
		webrtc.RTPCodecCapability{
			MimeType:    webrtc.MimeTypeOpus,
			ClockRate:   48000,
			Channels:    2,
			SDPFmtpLine: "minptime=10;useinbandfec=1",
		},
		"audio",
		"ev",
	)
	if err != nil {
		return err
	}
	sender, err := s.pc.AddTrack(s.track)
	if err != nil {
		return err
	}
	s.startWorker(func() { drainRTCP(sender) })
	s.pc.OnConnectionStateChange(s.connectionStateChanged)
	s.pc.OnTrack(func(track *webrtc.TrackRemote, _ *webrtc.RTPReceiver) {
		if track.Kind() == webrtc.RTPCodecTypeAudio {
			s.startWorker(func() { s.decodeTrack(track) })
		}
	})
	_, err = s.pc.CreateDataChannel("oai-events", nil)
	return err
}

func drainRTCP(sender *webrtc.RTPSender) {
	buffer := make([]byte, 1500)
	for {
		if _, _, err := sender.Read(buffer); err != nil {
			return
		}
	}
}

func (s *Session) connectionStateChanged(state webrtc.PeerConnectionState) {
	if state == webrtc.PeerConnectionStateConnected {
		s.mediaOnce.Do(func() { close(s.mediaReady) })
	}
	if state != webrtc.PeerConnectionStateFailed {
		return
	}
	err := errors.New("realtime WebRTC connection failed")
	s.signalError(err)
	s.startWorker(func() {
		select {
		case s.events <- Event{Type: EventTransportClosed, Text: err.Error(), Cause: err}:
		default:
		}
		go s.closeBackground()
	})
}

func gatherOffer(ctx context.Context, pc *webrtc.PeerConnection) (string, error) {
	offer, err := pc.CreateOffer(nil)
	if err != nil {
		return "", err
	}
	gathered := webrtc.GatheringCompletePromise(pc)
	if err = pc.SetLocalDescription(offer); err != nil {
		return "", err
	}
	select {
	case <-gathered:
		return pc.LocalDescription().SDP, nil
	case <-ctx.Done():
		return "", ctx.Err()
	}
}

func (s *Session) negotiate(
	ctx context.Context,
	client *http.Client,
	auth TokenSource,
	cfg Config,
) error {
	offer, err := gatherOffer(ctx, s.pc)
	if err != nil {
		return err
	}
	answer, id, err := CreateCall(ctx, client, auth, offer, cfg)
	if err != nil {
		return err
	}
	if err = s.pc.SetRemoteDescription(
		webrtc.SessionDescription{Type: webrtc.SDPTypeAnswer, SDP: answer},
	); err != nil {
		return err
	}
	return s.connectSideband(ctx, auth, cfg, id)
}

func (s *Session) connectSideband(
	ctx context.Context,
	auth TokenSource,
	cfg Config,
	id string,
) error {
	credential, err := auth.Credentials(ctx, false)
	if err != nil {
		return err
	}
	endpoint := "wss://api.openai.com/v1/live/" + url.PathEscape(id)
	if cfg.SidebandURL != "" {
		endpoint = strings.TrimRight(cfg.SidebandURL, "/") + "/" + url.PathEscape(id)
	}
	headers := http.Header{}
	authHeaders(headers, credential, cfg.UserAgent)
	ws, err := dialSideband(ctx, endpoint, headers)
	if err != nil {
		return err
	}
	if err = s.attachSideband(ws); err != nil {
		return err
	}
	s.startWorker(s.read)
	return nil
}

func (s *Session) attachSideband(ws *websocket.Conn) error {
	ws.SetReadLimit(1 << 20)
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		_ = ws.Close()
		return errSessionClosed
	}
	s.ws = ws
	return nil
}

func (s *Session) waitReady(ctx context.Context) error {
	mediaReady, controlReady := s.mediaReady, s.controlReady
	for mediaReady != nil || controlReady != nil {
		select {
		case <-mediaReady:
			mediaReady = nil
		case <-controlReady:
			controlReady = nil
		case err := <-s.readyError:
			return err
		case <-s.done:
			return errSessionClosed
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	select {
	case err := <-s.readyError:
		return err
	case <-s.done:
		return errSessionClosed
	case <-ctx.Done():
		return ctx.Err()
	default:
		return nil
	}
}

func dialSideband(
	ctx context.Context,
	endpoint string,
	headers http.Header,
) (*websocket.Conn, error) {
	var err error
	for attempt := 0; attempt < 4; attempt++ {
		var ws *websocket.Conn
		var resp *http.Response
		ws, resp, err = websocket.DefaultDialer.DialContext(ctx, endpoint, headers)
		if err == nil {
			return ws, nil
		}
		if rejection := sidebandRejection(resp); rejection != nil {
			return nil, rejection
		}
		if attempt < 3 {
			if err := waitSidebandRetry(ctx, attempt); err != nil {
				return nil, err
			}
		}
	}
	return nil, fmt.Errorf("realtime sideband: %w", err)
}

func sidebandRejection(resp *http.Response) error {
	if resp == nil {
		return nil
	}
	if resp.Body != nil {
		_ = resp.Body.Close()
	}
	if resp.StatusCode >= 300 && resp.StatusCode < 500 {
		return fmt.Errorf("realtime sideband rejected: HTTP %d", resp.StatusCode)
	}
	return nil
}

func waitSidebandRetry(ctx context.Context, attempt int) error {
	timer := time.NewTimer(time.Duration(100*(1<<attempt)) * time.Millisecond)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}

func (s *Session) closeBackground() { _ = s.Close(context.Background()) }

func (s *Session) startWorker(fn func()) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		return
	}
	s.workers.Add(1)
	go func() { defer s.workers.Done(); fn() }()
}

func (s *Session) signalError(err error) {
	select {
	case s.readyError <- err:
	default:
	}
}

// Events returns session-owned transcript, delegation, and lifecycle events.
func (s *Session) Events() <-chan Event { return s.events }

// AudioEvents returns decoded PCM frames separately from control events.
func (s *Session) AudioEvents() <-chan Event { return s.audioEvents }

// AudioEpoch advances before a speech-start event is published, so consumers
// can reject old buffered frames even before receiving that control event.
func (s *Session) AudioEpoch() uint64 { return s.audioEpoch.Load() }

func (s *Session) emit(e Event) {
	select {
	case s.events <- e:
	case <-s.done:
	}
}

func (s *Session) read() {
	defer func() { go s.closeBackground() }()
	for {
		_, raw, err := s.ws.ReadMessage()
		if err != nil {
			s.signalError(err)
			s.emit(Event{Type: EventTransportClosed, Text: "realtime sideband closed", Cause: err})
			return
		}
		if err = s.handleSidebandEvent(raw); err != nil {
			s.signalError(err)
			return
		}
	}
}

// ClosedError preserves the server's final reason independently of diagnostics.
type ClosedError struct{ Reason string }

func (e *ClosedError) Error() string { return "realtime session closed: " + e.Reason }

// IsExpired reports confirmed server expiry, not a transport interruption.
func IsExpired(err error) bool {
	var e *ClosedError
	return errors.As(err, &e) && e.Reason == "expired"
}

func (s *Session) handleSidebandEvent(raw []byte) error {
	if s.trace != nil {
		s.trace(json.RawMessage(raw))
	}
	e, err := ParseEvent(raw)
	if err != nil {
		s.emit(Event{Type: EventMalformed})
		return nil
	}
	return s.handleEvent(e)
}

func (s *Session) handleEvent(e Event) error {
	if e.Type == "session.started" || e.Type == "session.updated" {
		s.controlOnce.Do(func() { close(s.controlReady) })
	}
	if e.Type == "session.closed" {
		cause := &ClosedError{Reason: e.Text}
		s.finalOnce.Do(func() { close(s.finalized) })
		s.emit(Event{Type: EventTransportClosed, Text: e.Text, Cause: cause})
		return cause
	}
	if e.Type == EventSpeechStarted {
		e.AudioEpoch = s.audioEpoch.Add(1)
	}
	if e.Type == EventError {
		s.signalError(errors.New(e.Text))
	}
	if e.Role != "" || e.Type == EventDelegationCreated || e.Type == EventError ||
		e.Type == EventSpeechStarted {
		s.emit(e)
	}
	return nil
}

// SendAudio writes one 960-byte, 20 ms PCM16 mono frame at 24 kHz.
func (s *Session) SendAudio(ctx context.Context, pcm []byte) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		return errSessionClosed
	}
	if len(pcm) != pcmFrameBytes {
		return errors.New("realtime audio requires 960 bytes of PCM16 mono at 24 kHz")
	}
	samples := make([]int16, pcmFrameSamples)
	for i := range samples {
		samples[i] = int16(uint16(pcm[2*i]) | uint16(pcm[2*i+1])<<8)
	}
	packet := make([]byte, maxOpusPacketBytes)
	n, err := s.encoder.Encode(samples, pcmFrameSamples, packet)
	if err != nil {
		return err
	}
	if err = ctx.Err(); err != nil {
		return err
	}
	return s.track.WriteSample(media.Sample{Data: packet[:n], Duration: 20 * time.Millisecond})
}

func (s *Session) sendLocked(ctx context.Context, v any) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	data, err := json.Marshal(v)
	if err != nil {
		return err
	}
	deadline, _ := ctx.Deadline()
	if err = s.ws.SetWriteDeadline(deadline); err != nil {
		return err
	}
	canceled := make(chan struct{})
	stop := context.AfterFunc(ctx, func() { _ = s.ws.Close(); close(canceled) })
	err = s.ws.WriteMessage(websocket.TextMessage, data)
	if !stop() {
		<-canceled
		return ctx.Err()
	}
	return err
}

func (s *Session) acquire(ctx context.Context) error {
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-s.done:
		return errSessionClosed
	default:
	}
	select {
	case s.writer <- struct{}{}:
	case <-ctx.Done():
		return ctx.Err()
	case <-s.done:
		return errSessionClosed
	}
	select {
	case <-s.done:
		<-s.writer
		return errSessionClosed
	default:
	}
	return nil
}

type appendMessage struct {
	Type         string             `json:"type"`
	DelegationID string             `json:"delegation_item_id,omitempty"`
	Channel      string             `json:"channel,omitempty"`
	Content      []inputTextContent `json:"content"`
}

// ValidateMessage rejects empty, invalid UTF-8, or over-8-KiB conversation input.
func ValidateMessage(text string) error {
	if strings.TrimSpace(text) == "" {
		return errors.New("realtime message is empty")
	}
	if !utf8.ValidString(text) {
		return errors.New("realtime message is not valid UTF-8")
	}
	if len(text) > 8192 {
		return errors.New("realtime message exceeds 8 KiB")
	}
	return nil
}

func (s *Session) append(ctx context.Context, text, channel, id string) error {
	if err := ValidateMessage(text); err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	if err := s.acquire(ctx); err != nil {
		return err
	}
	defer func() { <-s.writer }()
	kind := "session.context.append"
	if id != "" {
		kind = "delegation.context.append"
	}
	for len(text) > 0 {
		n := min(500, len(text))
		for n < len(text) && !utf8.RuneStart(text[n]) {
			n--
		}
		if err := s.sendLocked(
			ctx,
			appendMessage{kind, id, channel, []inputTextContent{{"input_text", text[:n]}}},
		); err != nil {
			return err
		}
		text = text[n:]
	}
	return nil
}

// AppendMessage sends ordinary user input as serialized, UTF-8-safe chunks.
func (s *Session) AppendMessage(ctx context.Context, text string) error {
	return s.append(ctx, text, "", "")
}

// AppendGuidance sends speakable guidance when prompt is true, otherwise commentary.
func (s *Session) AppendGuidance(ctx context.Context, text string, prompt bool) error {
	channel := "commentary"
	if prompt {
		channel = "speakable"
	}
	return s.append(ctx, text, channel, "")
}

// AppendDelegation appends speakable results to the specified client delegation.
func (s *Session) AppendDelegation(ctx context.Context, id, text string) error {
	if id == "" {
		return errors.New("realtime delegation ID is required")
	}
	return s.append(ctx, text, "speakable", id)
}

// AppendAdvisory sends at most 500 bytes of commentary without waiting for admission.
func (s *Session) AppendAdvisory(ctx context.Context, text string) error {
	if err := ValidateMessage(text); err != nil {
		return err
	}
	if len(text) > 500 {
		return errors.New("realtime advisory exceeds 500 bytes")
	}
	ctx, cancel := context.WithTimeout(ctx, 250*time.Millisecond)
	defer cancel()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-s.done:
		return errSessionClosed
	default:
	}
	select {
	case s.writer <- struct{}{}:
	default:
		return ErrAdvisoryWriterBusy
	}
	defer func() { <-s.writer }()
	select {
	case <-s.done:
		return errSessionClosed
	default:
	}
	return s.sendLocked(
		ctx,
		appendMessage{
			Type:    "session.context.append",
			Channel: "commentary",
			Content: []inputTextContent{{"input_text", text}},
		},
	)
}

func (s *Session) beginClose() {
	s.mu.Lock()
	s.closed = true
	close(s.done)
	s.mu.Unlock()
	go s.cleanup()
}

func (s *Session) cleanup() {
	if s.ws != nil {
		s.finalize()
		_ = s.ws.Close()
	}
	if s.pc != nil {
		_ = s.pc.Close()
	}
	s.workers.Wait()
	close(s.events)
	close(s.audioEvents)
	close(s.joined)
}

func (s *Session) finalize() {
	select {
	case s.writer <- struct{}{}:
	default:
		return
	}
	defer func() { <-s.writer }()
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	message := struct {
		Type string `json:"type"`
	}{"session.close"}
	if s.sendLocked(ctx, message) != nil {
		return
	}
	select {
	case <-s.finalized:
	case <-ctx.Done():
	}
}

// Close initiates cleanup once and waits for workers within ctx or two seconds.
// If joining times out, cleanup continues and another Close can wait again.
func (s *Session) Close(ctx context.Context) error {
	s.closeOnce.Do(s.beginClose)
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	select {
	case <-s.joined:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}
