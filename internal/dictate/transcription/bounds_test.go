package transcription

import (
	"context"
	"strings"
	"testing"
	"time"
)

func TestRecordingBound(t *testing.T) {
	s := audioSender{ctx: context.Background(), rate: 8000, samples: 8000 * 60, start: time.Now()}
	if err := s.frame(Audio{PCM: make([]byte, 2), SampleRate: 8000}); err == nil {
		t.Fatal("accepted more than 60 seconds")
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
