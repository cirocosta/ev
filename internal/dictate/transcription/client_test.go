package transcription

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"golang.org/x/net/websocket"
)

type authStub struct{ err error }

func (a authStub) Credentials(context.Context, bool) (Credentials, error) {
	return Credentials{Token: "secret-test-token", AccountID: "test-account"}, a.err
}

func fixture(t *testing.T, handler func(*websocket.Conn)) *Client {
	t.Helper()
	server := httptest.NewServer(
		websocket.Server{Handshake: func(c *websocket.Config, r *http.Request) error {
			if r.Header.Get("Authorization") != "Bearer secret-test-token" ||
				r.Header.Get("ChatGPT-Account-ID") != "test-account" {
				t.Error("missing subscription authentication")
			}
			if r.Header.Get("OAI-Product-Sku") != "CODEX" || r.Header.Get("originator") != "ev" ||
				r.Header.Get("User-Agent") != "cirocosta/ev/dictation" {
				t.Error("missing dictation product identity")
			}
			c.Protocol = []string{"chatgpt-dictation"}
			return nil
		}, Handler: handler},
	)
	t.Cleanup(server.Close)
	return &Client{Auth: authStub{}, Endpoint: "ws" + strings.TrimPrefix(server.URL, "http")}
}

func sendEvent(c *websocket.Conn, seq int, kind, id, text string, revision int) {
	_ = websocket.JSON.Send(
		c,
		event{Type: kind, Sequence: seq, Utterance: id, Text: text, Revision: revision},
	)
}

func ready(c *websocket.Conn) bool {
	var msg map[string]any
	if websocket.JSON.Receive(c, &msg) != nil {
		return false
	}
	sendEvent(c, 1, "session.started", "", "", 0)
	return true
}

func drain(c *websocket.Conn) {
	for {
		var msg map[string]any
		if websocket.JSON.Receive(c, &msg) != nil || msg["type"] == "session.close" {
			return
		}
	}
}

func closed(c *websocket.Conn, seq int) {
	_ = websocket.JSON.Send(
		c,
		map[string]any{
			"type":        "session.updated",
			"sequence_no": seq,
			"session":     map[string]string{"status": "closed"},
		},
	)
}

func frames() <-chan Audio {
	ch := make(chan Audio, 1)
	ch <- Audio{make([]byte, 160), 8000}
	close(ch)
	return ch
}

func TestStreamFinalization(t *testing.T) {
	for _, tc := range []struct {
		name           string
		partial, final bool
		want           string
		wantErr        bool
	}{
		{"final", true, true, "hello", false}, {"partial", true, false, "hello", true}, {"silence", false, false, "", false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			client := fixture(t, func(c *websocket.Conn) {
				if !ready(c) {
					return
				}
				sendEvent(c, 2, "speech.started", "a", "", 0)
				if tc.partial {
					sendEvent(c, 3, "transcript.segment", "a", "hello", 1)
				}
				drain(c)
				if tc.final {
					sendEvent(c, 4, "transcript.final", "a", "hello", 2)
				}
				closed(c, 5)
			})
			var previews []string
			text, err := client.Stream(
				context.Background(),
				frames(),
				func(s string) { previews = append(previews, s) },
			)
			if text != tc.want || (err != nil) != tc.wantErr {
				t.Fatalf("got %q, %v", text, err)
			}
			if tc.partial && len(previews) == 0 {
				t.Fatal("missing preview")
			}
		})
	}
}

func TestStreamFailure(t *testing.T) {
	for _, kind := range []string{"startup", "disconnect", "sequence", "oversized", "server-error", "premature-close"} {
		t.Run(kind, func(t *testing.T) {
			client := fixture(t, func(c *websocket.Conn) {
				if kind == "startup" {
					sendEvent(c, 1, "wrong", "", "", 0)
					return
				}
				if !ready(c) {
					return
				}
				switch kind {
				case "sequence":
					sendEvent(c, 1, "speech.started", "a", "", 0)
				case "oversized":
					_ = websocket.Message.Send(c, strings.Repeat("x", maxMessage+1))
				case "server-error":
					sendEvent(c, 2, "session.error", "", "secret-test-token", 0)
				case "premature-close":
					closed(c, 2)
				}
			})
			ch := make(chan Audio, 1)
			ch <- Audio{make([]byte, 160), 8000}
			ctx, cancel := context.WithTimeout(context.Background(), time.Second)
			defer cancel()
			_, err := client.Stream(ctx, ch, nil)
			if err == nil || strings.Contains(err.Error(), "secret-test-token") {
				t.Fatalf("unsafe or absent error: %v", err)
			}
		})
	}
}

func TestCancellation(t *testing.T) {
	for _, stage := range []string{"startup", "audio", "finalization"} {
		t.Run(stage, func(t *testing.T) {
			client := fixture(t, func(c *websocket.Conn) {
				if stage != "startup" {
					if !ready(c) {
						return
					}
				}
				var msg any
				for websocket.JSON.Receive(c, &msg) == nil {
					msg = nil
				}
			})
			ch := make(chan Audio, 1)
			ch <- Audio{make([]byte, 160), 8000}
			if stage == "finalization" {
				close(ch)
			}
			ctx, cancel := context.WithTimeout(context.Background(), 40*time.Millisecond)
			defer cancel()
			_, err := client.Stream(ctx, ch, nil)
			if !errors.Is(err, context.DeadlineExceeded) {
				t.Fatalf("got %v", err)
			}
		})
	}
}

func TestEmptyAndValidation(t *testing.T) {
	ch := make(chan Audio)
	close(ch)
	if s, e := (&Client{}).Stream(context.Background(), ch, nil); s != "" || e != nil {
		t.Fatalf("%q %v", s, e)
	}
	for _, f := range []Audio{{nil, 0}, {make([]byte, 1), 8000}, {make([]byte, 16002), 8000}} {
		ch := make(chan Audio, 1)
		ch <- f
		close(ch)
		if _, e := (&Client{}).Stream(context.Background(), ch, nil); e == nil {
			t.Fatal("accepted invalid frame")
		}
	}
	client := &Client{Auth: authStub{}, Endpoint: "ws://example.com"}
	if _, e := client.Stream(context.Background(), frames(), nil); e == nil {
		t.Fatal("accepted credential destination")
	}
	client = &Client{Auth: authStub{errors.New("secret-test-token")}}
	if _, e := client.Stream(
		context.Background(),
		frames(),
		nil,
	); e == nil ||
		strings.Contains(e.Error(), "secret-test-token") {
		t.Fatalf("unsafe auth error %v", e)
	}
}

func TestRevisionsAndOrder(t *testing.T) {
	var s transcripts
	events := []event{
		{Type: "speech.started", Sequence: 1, Utterance: "a"},
		{Type: "speech.started", Sequence: 2, Utterance: "b"},
		{Type: "transcript.final", Sequence: 3, Utterance: "b", Text: "second", Revision: 2},
		{Type: "transcript.segment", Sequence: 4, Utterance: "a", Text: "wrong", Revision: 1},
		{Type: "transcript.final", Sequence: 5, Utterance: "a", Text: "first", Revision: 2},
		{Type: "transcript.segment", Sequence: 6, Utterance: "a", Text: "stale", Revision: 3},
	}
	for _, e := range events {
		if _, err := s.apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if s.text() != "first second" || !s.complete() {
		t.Fatalf("%q", s.text())
	}
	if _, err := s.apply(events[0]); err == nil {
		t.Fatal("accepted old sequence")
	}
}

func TestPacingAndSenderFailure(t *testing.T) {
	for _, invalid := range []bool{false, true} {
		t.Run(map[bool]string{false: "paced", true: "sender-error"}[invalid], func(t *testing.T) {
			client := fixture(t, func(c *websocket.Conn) {
				if !ready(c) {
					return
				}
				drain(c)
				closed(c, 2)
			})
			ch := make(chan Audio, 2)
			ch <- Audio{make([]byte, 4800), 8000}
			if invalid {
				ch <- Audio{nil, 16000}
			}
			close(ch)
			start := time.Now()
			_, err := client.Stream(context.Background(), ch, nil)
			if (err != nil) != invalid {
				t.Fatalf("%v", err)
			}
			if time.Since(start) < 180*time.Millisecond {
				t.Fatal("audio was not paced")
			}
		})
	}
}

func TestAudioCapturedDuringStartupDoesNotDelayFinish(t *testing.T) {
	// audio recorded while the session starts goes out at once: pacing it
	// from the start of sending would add the startup time to every finish.
	client := fixture(t, func(c *websocket.Conn) {
		time.Sleep(400 * time.Millisecond)
		if !ready(c) {
			return
		}
		drain(c)
		closed(c, 2)
	})
	ch := make(chan Audio, 32)
	released := make(chan time.Time, 1)
	go func() {
		for range 20 {
			ch <- Audio{make([]byte, 320), 8000} // 20 ms
			time.Sleep(20 * time.Millisecond)
		}
		released <- time.Now()
		close(ch)
	}()
	if _, err := client.Stream(context.Background(), ch, nil); err != nil {
		t.Fatal(err)
	}
	if lag := time.Since(<-released); lag > 200*time.Millisecond {
		t.Fatalf("finished %v after the last audio", lag)
	}
}
