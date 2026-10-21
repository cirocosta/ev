package transcription

import (
	"context"
	"strings"
	"testing"
	"time"

	"golang.org/x/net/websocket"
)

func TestRecordingBound(t *testing.T) {
	for _, tc := range []struct {
		name    string
		samples int
		wantErr bool
	}{
		{"past one minute", 8000 * 60, false},
		{"three minutes", 8000 * 180, false},
		{"exactly five minutes", 8000*300 - 1, false},
		{"past five minutes", 8000 * 300, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			client := fixture(t, drain)
			ctx, cancel := context.WithTimeout(context.Background(), time.Second)
			defer cancel()
			conn, err := client.connect(ctx)
			if err != nil {
				t.Fatal(err)
			}
			defer closeConnection(conn)
			s := audioSender{
				ctx:     ctx,
				conn:    conn,
				rate:    8000,
				samples: tc.samples,
				start:   time.Now().Add(-5 * time.Minute),
			}
			err = s.frame(Audio{PCM: make([]byte, 2), SampleRate: 8000})
			if (err != nil) != tc.wantErr {
				t.Fatalf("frame error = %v, want error = %v", err, tc.wantErr)
			}
		})
	}
}

func TestSessionAllowsFiveMinuteRecording(t *testing.T) {
	client := fixture(t, func(c *websocket.Conn) {
		var msg struct {
			Config struct {
				SessionTTL int `json:"session_ttl_ms"`
			} `json:"config"`
		}
		if err := websocket.JSON.Receive(c, &msg); err != nil {
			t.Error(err)
			return
		}
		if msg.Config.SessionTTL < 330000 {
			t.Errorf(
				"session TTL = %d ms, want at least five minutes plus startup and finish time",
				msg.Config.SessionTTL,
			)
		}
		sendEvent(c, 1, "session.started", "", "", 0)
		drain(c)
		closed(c, 2)
	})
	if _, err := client.Stream(context.Background(), frames(), nil); err != nil {
		t.Fatal(err)
	}
}

func TestTranscriptBounds(t *testing.T) {
	for _, tc := range []struct {
		name    string
		initial transcripts
		ev      event
	}{
		{"missing ID", transcripts{}, event{Type: "speech.started", Sequence: 1}},
		{"negative revision", transcripts{}, event{Type: "transcript.final", Sequence: 1, Utterance: "a", Revision: -1}},
		{"text size", transcripts{}, event{Type: "transcript.final", Sequence: 1, Utterance: "a", Text: strings.Repeat("x", maxMessage+1)}},
		{"utterance count", transcripts{order: make([]string, 1000)}, event{Type: "speech.started", Sequence: 1, Utterance: "a"}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if _, err := tc.initial.apply(tc.ev); err == nil {
				t.Fatal("accepted invalid event")
			}
		})
	}
}

func TestUtteranceIDBounds(t *testing.T) {
	for _, kind := range []string{"speech.started", "transcript.segment", "transcript.final"} {
		t.Run(kind, func(t *testing.T) {
			var s transcripts
			valid := strings.Repeat("a", 256)
			if _, err := s.apply(event{Type: kind, Sequence: 1, Utterance: valid}); err != nil {
				t.Fatal(err)
			}
			large := strings.Repeat("x", 500<<10)
			for i := 0; i < 1000; i++ {
				id := large
				if i%2 == 0 {
					id = valid + "x"
				}
				if _, err := s.apply(
					event{Type: kind, Sequence: i + 2, Utterance: id},
				); err == nil {
					t.Fatal("accepted oversized utterance ID")
				}
			}
			if len(s.order) != 1 || len(s.states) != 1 || s.order[0] != valid {
				t.Fatal("retained rejected utterance IDs")
			}
		})
	}
}

func TestMixedUnfinalizedUtterance(t *testing.T) {
	s := transcripts{
		order:  []string{"a", "b"},
		states: map[string]utterance{"a": {text: "recognized", final: true}, "b": {}},
	}
	if s.complete() {
		t.Fatal("accepted missing final for second utterance")
	}
}

func TestNoDialBeforeFirstFrame(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), time.Millisecond)
	defer cancel()
	_, err := (&Client{}).Stream(ctx, make(chan Audio), nil)
	if err != context.DeadlineExceeded {
		t.Fatalf("got %v", err)
	}
}
