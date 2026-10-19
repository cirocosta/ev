package cli

import (
	"testing"

	"github.com/cirocosta/ev/internal/voice"
)

func TestVoiceChangeSpeaksOnlyOfThisSession(t *testing.T) {
	const here, there = "s1", "s2"
	connecting := voice.State{Status: voice.StatusConnecting, Session: here}
	live := voice.State{Status: voice.StatusLive, Session: here}
	for _, c := range []struct {
		prev, next voice.State
		want       string
	}{
		{voice.State{Status: voice.StatusOff}, connecting, ""},
		{connecting, live, "voice live; speak to the session. /voice mute pauses the microphone"},
		{live, live, ""},
		{live, voice.State{Status: voice.StatusError, Session: here, Error: "boom"}, "voice stopped: boom"},
		{live, voice.State{Status: voice.StatusConnecting, Session: there}, "voice moved to session s2"},
		{live, voice.State{Status: voice.StatusOff}, "voice off; the session's work is unchanged"},
		{live, voice.State{Status: voice.StatusOff, Error: "the session was closed"}, "voice ended: the session was closed"},
		{voice.State{Status: voice.StatusLive, Session: there}, voice.State{Status: voice.StatusOff}, ""},
	} {
		if got := voiceChange(c.prev, c.next, here); got != c.want {
			t.Errorf("%s -> %s: %q, want %q", c.prev.Status, c.next.Status, got, c.want)
		}
	}
}

func TestVoiceStatusIsQuiet(t *testing.T) {
	muted := voice.State{Status: voice.StatusMuted, Machine: "xps"}
	if got := voiceStatus(muted, true); got != "Voice live on xps . muted" {
		t.Fatalf("remote muted = %q", got)
	}
	if got := voiceStatus(
		voice.State{Status: voice.StatusLive, Machine: "mac"},
		false,
	); got != "Voice live" {
		t.Fatalf("local live = %q", got)
	}
	if got := clip("abcdefgh", 3); got != "...fgh" {
		t.Fatalf("clip = %q", got)
	}
}
