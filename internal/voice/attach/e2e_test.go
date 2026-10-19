package attach

import (
	"bufio"
	"bytes"
	"context"
	"encoding/binary"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gorilla/websocket"
	"github.com/pion/webrtc/v4"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/voice"
	"github.com/cirocosta/ev/internal/voice/audio"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

// answer is a model that answers every turn with the same words.
type answer string

func (a answer) Model() string { return "answer" }

func (a answer) Complete(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
	return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: string(a)}}, nil
}

type fixtureTokens struct{}

func (fixtureTokens) Credentials(context.Context, bool) (realtime.Credentials, error) {
	return realtime.Credentials{Token: "fixture", AccountID: "account"}, nil
}

// peer is a loopback stand-in for the subscription voice service: a pion
// peer for media and a sideband that speaks the given events, then
// collects what the client appends to each delegation.
type peer struct {
	server   *httptest.Server
	remote   *webrtc.PeerConnection
	speak    chan map[string]any
	mu       sync.Mutex
	appended map[string]string
	changed  chan struct{}
}

func newPeer(t *testing.T) *peer {
	t.Helper()
	remote, err := webrtc.NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = remote.Close() })
	track, err := webrtc.NewTrackLocalStaticSample(
		webrtc.RTPCodecCapability{MimeType: webrtc.MimeTypeOpus, ClockRate: 48000, Channels: 2},
		"audio", "fixture",
	)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := remote.AddTrack(track); err != nil {
		t.Fatal(err)
	}
	p := &peer{
		remote: remote, speak: make(chan map[string]any, 8),
		appended: make(map[string]string), changed: make(chan struct{}, 64),
	}
	p.server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasPrefix(r.URL.Path, "/sideband/") {
			p.sideband(w, r)
			return
		}
		p.call(t, w, r)
	}))
	t.Cleanup(p.server.Close)
	return p
}

func (p *peer) call(t *testing.T, w http.ResponseWriter, r *http.Request) {
	var body struct{ SDP string }
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
		http.Error(w, "bad payload", http.StatusBadRequest)
		return
	}
	offer := webrtc.SessionDescription{Type: webrtc.SDPTypeOffer, SDP: body.SDP}
	if err := p.remote.SetRemoteDescription(offer); err != nil {
		t.Error(err)
		return
	}
	answer, err := p.remote.CreateAnswer(nil)
	if err != nil {
		t.Error(err)
		return
	}
	gathered := webrtc.GatheringCompletePromise(p.remote)
	if err := p.remote.SetLocalDescription(answer); err != nil {
		t.Error(err)
		return
	}
	<-gathered
	w.Header().Set("Location", "/rtc_fixture")
	_, _ = io.WriteString(w, p.remote.LocalDescription().SDP)
}

func (p *peer) sideband(w http.ResponseWriter, r *http.Request) {
	ws, err := (&websocket.Upgrader{}).Upgrade(w, r, nil)
	if err != nil {
		return
	}
	defer func() { _ = ws.Close() }()
	var writes sync.Mutex
	write := func(v any) error { writes.Lock(); defer writes.Unlock(); return ws.WriteJSON(v) }
	if write(map[string]string{"type": "session.started"}) != nil {
		return
	}
	done := make(chan struct{})
	defer close(done)
	go func() {
		for {
			select {
			case e := <-p.speak:
				_ = write(e)
			case <-done:
				return
			}
		}
	}()
	for {
		var m struct {
			Type       string `json:"type"`
			Delegation string `json:"delegation_item_id"`
			Content    []struct{ Text string }
		}
		if ws.ReadJSON(&m) != nil {
			return
		}
		if m.Type == "session.close" {
			_ = write(map[string]string{"type": "session.closed", "reason": "client_requested"})
			return
		}
		p.mu.Lock()
		for _, c := range m.Content {
			p.appended[m.Delegation] += c.Text
		}
		p.mu.Unlock()
		p.changed <- struct{}{}
	}
}

// waitAppended waits until the text appended to delegation id holds want.
func (p *peer) waitAppended(t *testing.T, id, want string) {
	t.Helper()
	timeout := time.After(15 * time.Second)
	for {
		p.mu.Lock()
		got := p.appended[id]
		p.mu.Unlock()
		if strings.Contains(got, want) {
			return
		}
		select {
		case <-p.changed:
		case <-timeout:
			t.Fatalf("delegation %s got %q, want %q", id, got, want)
		}
	}
}

// silence writes a short WAV file of 24 kHz mono silence.
func silence(t *testing.T) string {
	t.Helper()
	pcm := make([]byte, 9600)
	var b bytes.Buffer
	b.WriteString("RIFF")
	_ = binary.Write(&b, binary.LittleEndian, uint32(36+len(pcm)))
	b.WriteString("WAVEfmt ")
	for _, v := range []any{
		uint32(16), uint16(1), uint16(1), uint32(24000), uint32(48000), uint16(2), uint16(16),
	} {
		_ = binary.Write(&b, binary.LittleEndian, v)
	}
	b.WriteString("data")
	_ = binary.Write(&b, binary.LittleEndian, uint32(len(pcm)))
	b.Write(pcm)
	path := filepath.Join(t.TempDir(), "silence.wav")
	if err := os.WriteFile(path, b.Bytes(), 0o600); err != nil {
		t.Fatal(err)
	}
	return path
}

// TestVoiceDelegatesToASessionAndSpeaksItsResult runs a server with voice,
// a session, and a loopback voice service: a spoken request reaches the
// session as voice input, its turn's answer goes back to the delegation,
// clients see the request's statuses, and the log keeps the transcript.
func TestVoiceDelegatesToASessionAndSpeaksItsResult(t *testing.T) {
	manager, err := session.NewManager(session.Deps{
		Dir: filepath.Join(t.TempDir(), "sessions"),
		Runtime: func(event.Settings) (agent.Runtime, error) {
			return agent.Native{Provider: answer("all 12 tests pass"), Window: 100000}, nil
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	p := newPeer(t)
	owner := New(Config{
		Sessions: manager,
		Tokens:   fixtureTokens{},
		Audio:    audio.Config{Input: silence(t), Output: audio.OutputNone},
		start: func(ctx context.Context, c voice.Config) (voiceSession, error) {
			c.BaseURL = p.server.URL
			c.SidebandURL = "ws" + strings.TrimPrefix(p.server.URL, "http") + "/sideband"
			return voice.Start(ctx, c)
		},
	})
	config := server.Config{
		Sessions: manager, Dir: t.TempDir(), Build: "test", Voice: owner,
		Defaults: event.Settings{Model: "answer", Permissions: event.FullAccess},
	}
	ts := httptest.NewServer(server.Handler(config, true, ""))
	t.Cleanup(func() {
		ts.CloseClientConnections()
		ts.Close()
		owner.Close()
		_ = manager.Shutdown()
	})
	id := event.NewID()
	call(t, ts, "/v1/sessions", server.CreateRequest{ID: id}, nil)
	frames := stream(t, ts, "/v1/voice/events")
	if f := next(t, frames, voice.FrameState); f.State.Status != voice.StatusOff {
		t.Fatalf("first state = %+v", f.State)
	}
	var state voice.State
	call(t, ts, "/v1/voice", voice.Control{Action: voice.ActionStart, Session: id}, &state)
	if state.Status != voice.StatusConnecting || state.Session != id {
		t.Fatalf("start answered %+v", state)
	}
	for f := next(t, frames, voice.FrameState); f.State.Status != voice.StatusLive; {
		f = next(t, frames, voice.FrameState)
	}
	p.speak <- map[string]any{
		"type": "conversation.item.input_audio_transcription.completed", "item_id": "u1",
		"transcript": "run the tests please",
	}
	if f := next(t, frames, voice.FrameTranscript); f.Text != "run the tests please" || !f.Final {
		t.Fatalf("transcript = %+v", f)
	}
	p.speak <- map[string]any{"type": "delegation.created", "item": map[string]any{
		"id": "del_1", "type": "delegation", "target": "client",
		"content": []map[string]string{{"type": "input_text", "text": "Run the tests."}},
	}}
	for _, status := range []string{"sent", "accepted", "running", "done"} {
		if f := next(t, frames, voice.FrameRequest); f.Status != status || f.ID != "del_1" {
			t.Fatalf("request frame = %+v, want %s", f, status)
		}
	}
	p.waitAppended(t, "del_1", "all 12 tests pass")
	call(t, ts, "/v1/voice", voice.Control{Action: voice.ActionStop}, &state)
	for f := next(t, frames, voice.FrameState); f.State.Status != voice.StatusOff; {
		f = next(t, frames, voice.FrameState)
	}
	owner.Close()
	s, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	checkLog(t, s)
}

func checkLog(t *testing.T, s *session.Session) {
	t.Helper()
	sub, err := s.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	defer sub.Close()
	var actions []string
	var input *event.Input
	for _, e := range sub.Replay {
		switch e.Type {
		case event.TypeVoice:
			actions = append(actions, e.Voice.Action+":"+e.Voice.Text)
		case event.TypeInput:
			input = e.Input
		}
	}
	want := "start: utterance:run the tests please end:"
	if strings.Join(actions, " ") != want {
		t.Fatalf("voice events = %q", actions)
	}
	if input == nil || input.Voice == nil || input.Voice.Request != "del_1" ||
		input.Voice.Human != "run the tests please" || !strings.Contains(input.Text, "Run the tests.") {
		t.Fatalf("input = %+v", input)
	}
}

func call(t *testing.T, ts *httptest.Server, path string, body, out any) {
	t.Helper()
	data, _ := json.Marshal(body)
	request, _ := http.NewRequest(http.MethodPost, ts.URL+path, bytes.NewReader(data))
	request.Header.Set(server.HeaderClient, "mac")
	response, err := ts.Client().Do(request)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = response.Body.Close() }()
	if response.StatusCode != http.StatusOK {
		b, _ := io.ReadAll(response.Body)
		t.Fatalf("%s = %d %s", path, response.StatusCode, b)
	}
	if out != nil {
		if err := json.NewDecoder(response.Body).Decode(out); err != nil {
			t.Fatal(err)
		}
	}
}

func stream(t *testing.T, ts *httptest.Server, path string) <-chan voice.Frame {
	t.Helper()
	request, _ := http.NewRequest(http.MethodGet, ts.URL+path, nil)
	request.Header.Set(server.HeaderClient, "mac")
	response, err := ts.Client().Do(request)
	if err != nil {
		t.Fatal(err)
	}
	frames := make(chan voice.Frame, 256)
	go func() {
		defer func() { _ = response.Body.Close() }()
		scanner := bufio.NewScanner(response.Body)
		for scanner.Scan() {
			var f voice.Frame
			if json.Unmarshal(scanner.Bytes(), &f) == nil {
				frames <- f
			}
		}
	}()
	return frames
}

// next returns the next frame of kind, skipping others.
func next(t *testing.T, frames <-chan voice.Frame, kind string) voice.Frame {
	t.Helper()
	timeout := time.After(15 * time.Second)
	for {
		select {
		case f := <-frames:
			if f.Type == kind {
				return f
			}
		case <-timeout:
			t.Fatalf("no %s frame", kind)
		}
	}
}
