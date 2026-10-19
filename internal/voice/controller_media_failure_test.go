package voice

import (
	"errors"
	"testing"

	"github.com/cirocosta/ev/internal/voice/realtime"
)

func TestMediaFailureStopsVoice(t *testing.T) {
	c, d := newCall(), newDevice()
	s := launch(t, c, d, Config{})
	cause := errors.New("read voice output audio: fixture RTP failure")
	c.events <- realtime.Event{Type: realtime.EventError, Text: cause.Error(), Cause: cause}
	take(t, s.Done())
	if !errors.Is(s.Err(), cause) || !c.closed.Load() || !d.closed.Load() {
		t.Fatalf("media failure did not release voice: %v", s.Err())
	}
}
