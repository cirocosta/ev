package realtime

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gorilla/websocket"
	"github.com/pion/webrtc/v4"
	"github.com/pion/webrtc/v4/pkg/media"
)

type recordingAuth struct{ force []bool }

func (a *recordingAuth) Credentials(_ context.Context, force bool) (Credentials, error) {
	a.force = append(a.force, force)
	return Credentials{Token: "fixture", AccountID: "account"}, nil
}

func TestEndpointPolicyAndRedirect(t *testing.T) {
	for _, cfg := range []Config{{BaseURL: "https://evil.example"}, {BaseURL: "http://chatgpt.com/backend-api/codex"}, {BaseURL: DefaultBaseURL + "?x=y"}, {SidebandURL: "wss://evil.example/live"}, {SidebandURL: "ws://user@localhost"}, {Model: "gpt-realtime"}} {
		if _, _, err := CreateCall(t.Context(), nil, fixtureAuth{}, "offer", cfg); err == nil {
			t.Fatalf("accepted endpoint config %+v", cfg)
		}
	}
	reached := false
	target := httptest.NewServer(
		http.HandlerFunc(func(_ http.ResponseWriter, _ *http.Request) { reached = true }),
	)
	defer target.Close()
	redirect := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, target.URL, http.StatusTemporaryRedirect)
	}))
	defer redirect.Close()
	if _, _, err := CreateCall(
		t.Context(),
		nil,
		fixtureAuth{},
		"offer",
		Config{BaseURL: redirect.URL},
	); err == nil {
		t.Fatal("redirect accepted")
	}
	if reached {
		t.Fatal("redirect forwarded credentials")
	}
}

func TestProviderRefresh(t *testing.T) {
	calls := 0
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		calls++
		if calls == 1 {
			w.WriteHeader(401)
			return
		}
		w.Header().Set("Location", "/rtc_fixture")
		_, _ = fmt.Fprint(w, "answer")
	}))
	defer server.Close()
	auth := &recordingAuth{}
	if _, _, err := CreateCall(
		t.Context(),
		nil,
		auth,
		"offer",
		Config{BaseURL: server.URL},
	); err != nil {
		t.Fatal(err)
	}
	if calls != 2 || len(auth.force) != 2 || auth.force[0] || !auth.force[1] {
		t.Fatalf("calls=%d forced=%v", calls, auth.force)
	}
}

// this fixture uses only loopback peers and synthetic silent PCM; no microphone
// device or subscription endpoint participates.
func TestLoopbackTransport(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	remote, err := webrtc.NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = remote.Close() }()
	track, err := webrtc.NewTrackLocalStaticSample(
		webrtc.RTPCodecCapability{MimeType: webrtc.MimeTypeOpus, ClockRate: 48000, Channels: 2},
		"audio",
		"fixture",
	)
	if err != nil {
		t.Fatal(err)
	}
	sender, err := remote.AddTrack(track)
	if err != nil {
		t.Fatal(err)
	}
	var workers sync.WaitGroup
	workers.Go(func() {
		b := make([]byte, 1500)
		for {
			if _, _, err := sender.Read(b); err != nil {
				return
			}
		}
	})
	receivedAudio := make(chan struct{}, 1)
	remote.OnTrack(func(track *webrtc.TrackRemote, _ *webrtc.RTPReceiver) {
		workers.Go(func() {
			if _, _, err := track.ReadRTP(); err == nil {
				receivedAudio <- struct{}{}
			}
		})
	})
	messages := make(chan appendMessage, 16)
	upgrader := websocket.Upgrader{}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasPrefix(r.URL.Path, "/sideband/") {
			if r.Header.Get("Authorization") != "Bearer fixture" {
				t.Error("sideband missing credentials")
			}
			ws, err := upgrader.Upgrade(w, r, nil)
			if err != nil {
				return
			}
			defer func() { _ = ws.Close() }()
			if err := ws.WriteJSON(map[string]string{"type": "session.started"}); err != nil {
				t.Error(err)
				return
			}
			if err := ws.WriteJSON(map[string]string{"type": EventSpeechStarted}); err != nil {
				t.Error(err)
				return
			}
			for {
				_, raw, err := ws.ReadMessage()
				if err != nil {
					return
				}
				var m appendMessage
				if json.Unmarshal(raw, &m) != nil {
					return
				}
				if m.Type == "session.close" {
					if err := ws.WriteJSON(
						map[string]string{"type": "session.closed", "reason": "client_requested"},
					); err != nil {
						t.Error(err)
					}
					return
				}
				messages <- m
			}
		}
		var body callRequestBody
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
			http.Error(w, "bad payload", 400)
			return
		}
		if err := remote.SetRemoteDescription(
			webrtc.SessionDescription{Type: webrtc.SDPTypeOffer, SDP: body.SDP},
		); err != nil {
			t.Error(err)
			http.Error(w, "bad offer", 400)
			return
		}
		answer, err := remote.CreateAnswer(nil)
		if err != nil {
			t.Error(err)
			return
		}
		gathered := webrtc.GatheringCompletePromise(remote)
		if err := remote.SetLocalDescription(answer); err != nil {
			t.Error(err)
			return
		}
		select {
		case <-gathered:
		case <-ctx.Done():
			return
		}
		w.Header().Set("Location", "/rtc_loopback")
		_, _ = io.WriteString(w, remote.LocalDescription().SDP)
	}))
	defer server.Close()
	s, err := Connect(
		ctx,
		server.Client(),
		fixtureAuth{},
		Config{
			BaseURL:     server.URL,
			SidebandURL: "ws" + strings.TrimPrefix(server.URL, "http") + "/sideband",
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = s.Close(context.Background()) }()
	select {
	case event := <-s.Events():
		if event.Type != EventSpeechStarted {
			t.Fatalf("event=%+v", event)
		}
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
	if err := s.AppendGuidance(ctx, "hello", true); err != nil {
		t.Fatal(err)
	}
	if err := s.AppendDelegation(ctx, "d1", "result"); err != nil {
		t.Fatal(err)
	}
	if err := s.AppendGuidance(ctx, "quiet", false); err != nil {
		t.Fatal(err)
	}
	if err := s.AppendAdvisory(ctx, "progress"); err != nil {
		t.Fatal(err)
	}
	for _, want := range []struct{ kind, channel, id, text string }{{"session.context.append", "speakable", "", "hello"}, {"delegation.context.append", "speakable", "d1", "result"}, {"session.context.append", "commentary", "", "quiet"}, {"session.context.append", "commentary", "", "progress"}} {
		select {
		case m := <-messages:
			if m.Type != want.kind || m.Channel != want.channel || m.DelegationID != want.id ||
				len(m.Content) != 1 ||
				m.Content[0].Text != want.text {
				t.Fatalf("message=%+v want=%+v", m, want)
			}
		case <-ctx.Done():
			t.Fatal(ctx.Err())
		}
	}
	for range 4 {
		if err := s.SendAudio(ctx, make([]byte, pcmFrameBytes)); err != nil {
			t.Fatal(err)
		}
	}
	select {
	case <-receivedAudio:
	case <-ctx.Done():
		t.Fatal("remote did not receive opus", ctx.Err())
	}
	encoder, err := newAudioEncoder()
	if err != nil {
		t.Fatal(err)
	}
	packet := make([]byte, maxOpusPacketBytes)
	n, err := encoder.Encode(make([]int16, pcmFrameSamples), pcmFrameSamples, packet)
	if err != nil {
		t.Fatal(err)
	}
	for range 4 {
		if err := track.WriteSample(
			media.Sample{Data: packet[:n], Duration: 20 * time.Millisecond},
		); err != nil {
			t.Fatal(err)
		}
	}
	select {
	case e := <-s.AudioEvents():
		if len(e.Audio) != pcmFrameBytes {
			t.Fatalf("audio bytes=%d", len(e.Audio))
		}
	case <-ctx.Done():
		t.Fatal("no decoded output", ctx.Err())
	}
	if err := s.Close(ctx); err != nil {
		t.Fatal(err)
	}
	if err := s.SendAudio(ctx, make([]byte, pcmFrameBytes)); err == nil {
		t.Fatal("audio after close accepted")
	}
	if err := remote.Close(); err != nil {
		t.Fatal(err)
	}
	workers.Wait()
}

func TestSpeechInterruptForwarded(t *testing.T) {
	s := &Session{events: make(chan Event, 1), done: make(chan struct{})}
	if err := s.handleSidebandEvent(
		[]byte(`{"type":"input_audio_buffer.speech_started"}`),
	); err != nil {
		t.Fatal(err)
	}
	select {
	case e := <-s.Events():
		if e.Type != EventSpeechStarted {
			t.Fatalf("event=%+v", e)
		}
	default:
		t.Fatal("interrupt lost")
	}
}
