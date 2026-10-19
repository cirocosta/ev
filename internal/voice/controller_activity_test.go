package voice

import (
	"testing"

	"github.com/cirocosta/ev/internal/voice/audio"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

func TestTranscriptActivityIgnoresAudioFrames(t *testing.T) {
	c, d := newCall(), newDevice()
	transcripts := make(chan realtime.Event, 8)
	s := launch(t, c, d, Config{Transcript: func(role, text string, final bool) {
		transcripts <- realtime.Event{Role: role, Text: text, Final: final}
	}})
	// silent microphone and playback frames must not produce transcript activity.
	d.captured <- audio.Chunk{Data: []byte{0, 0}}
	take(t, c.sent)
	c.audio <- realtime.Event{Audio: []byte{0, 0}}
	take(t, d.played)
	for _, role := range []string{realtime.RoleUser, realtime.RoleAssistant} {
		c.events <- realtime.Event{Role: role, Text: "actual delta"}
		got := take(t, transcripts)
		if got.Role != role || got.Text != "actual delta" || got.Final {
			t.Fatalf("transcript=%+v", got)
		}
	}
	if err := s.Close(); err != nil {
		t.Fatal(err)
	}
	if len(transcripts) != 0 {
		t.Fatalf("unexpected activity: %+v", <-transcripts)
	}
}
