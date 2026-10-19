package voice

import (
	"errors"
	"testing"

	"github.com/cirocosta/ev/internal/voice/realtime"
)

func TestMediaFailureStopsAndReportsVoice(t *testing.T) {
	c, d := newCall(), newDevice()
	reported := make(chan error, 1)
	s := launch(t, c, d, Config{Report: func(err error) { reported <- err }})
	cause := errors.New("read voice output audio: fixture RTP failure")
	c.events <- realtime.Event{Type: realtime.EventError, Text: cause.Error(), Cause: cause}
	take(t, s.Done())
	if !errors.Is(s.Err(), cause) || !c.closed.Load() || !d.closed.Load() {
		t.Fatalf("media failure did not release voice: %v", s.Err())
	}
	if err := take(t, reported); !errors.Is(err, cause) {
		t.Fatalf("reported=%v, want media cause", err)
	}
}
