package cli

import (
	"bytes"
	"context"
	"strings"
	"testing"

	"github.com/cirocosta/ev/cli/internal/term"
	evapi "github.com/cirocosta/ev/sdk/go/api"
	"github.com/cirocosta/ev/sdk/go/event"
)

func TestVoiceChangeSpeaksOnlyOfThisSession(t *testing.T) {
	const here, there = "s1", "s2"
	connecting := evapi.VoiceState{Status: evapi.VoiceStatusConnecting, Session: here}
	live := evapi.VoiceState{Status: evapi.VoiceStatusLive, Session: here}
	for _, c := range []struct {
		prev, next evapi.VoiceState
		want       string
	}{
		{evapi.VoiceState{Status: evapi.VoiceStatusOff}, connecting, ""},
		{connecting, live, "voice live; speak to the session. /voice mute pauses the microphone"},
		{live, live, ""},
		{live, evapi.VoiceState{Status: evapi.VoiceStatusError, Session: here, Error: "boom"}, "voice stopped: boom"},
		{live, evapi.VoiceState{Status: evapi.VoiceStatusConnecting, Session: there}, "voice moved to session s2"},
		{live, evapi.VoiceState{Status: evapi.VoiceStatusOff}, "voice off; the session's work is unchanged"},
		{live, evapi.VoiceState{Status: evapi.VoiceStatusOff, Error: "the session was closed"}, "voice ended: the session was closed"},
		{evapi.VoiceState{Status: evapi.VoiceStatusLive, Session: there}, evapi.VoiceState{Status: evapi.VoiceStatusOff}, ""},
	} {
		if got := voiceChange(c.prev, c.next, here); got != c.want {
			t.Errorf("%s -> %s: %q, want %q", c.prev.Status, c.next.Status, got, c.want)
		}
	}
}

func TestVoiceStatusIsQuiet(t *testing.T) {
	muted := evapi.VoiceState{Status: evapi.VoiceStatusMuted, Machine: "xps"}
	if got := voiceStatus(muted, true); got != "Voice live on xps . muted" {
		t.Fatalf("remote muted = %q", got)
	}
	if got := voiceStatus(
		evapi.VoiceState{Status: evapi.VoiceStatusLive, Machine: "mac"},
		false,
	); got != "Voice live" {
		t.Fatalf("local live = %q", got)
	}
	if got := clip("abcdefgh", 3); got != "...fgh" {
		t.Fatalf("clip = %q", got)
	}
}

func TestAttachmentVoiceAndDelegationStatusCoexist(t *testing.T) {
	for _, turn := range []string{"", "turn"} {
		t.Run("turn="+turn, func(t *testing.T) {
			var out bytes.Buffer
			u := &ui{app: &app{}, editor: term.NewEditor(&out, 240, 24)}
			s := newAttachment(context.Background(), u, parentID, "")
			s.state.Turn = turn
			s.state.Delegations = []event.DelegationState{{Child: childID, Status: "starting"}}
			s.voice.state = evapi.VoiceState{Status: evapi.VoiceStatusLive, Session: parentID}
			s.drawStatus()
			got := out.String()
			for _, want := range []string{"Voice live", "1 background child"} {
				if !strings.Contains(got, want) {
					t.Errorf("status missing %q: %q", want, got)
				}
			}
			want := "Esc to pause continuation"
			if turn != "" {
				want = "Esc to interrupt"
			}
			if !strings.Contains(got, want) {
				t.Errorf("status missing %q: %q", want, got)
			}
		})
	}
}
