package cli

import (
	"context"
	"errors"
	"strings"
	"time"

	"github.com/cirocosta/ev/cli/internal/term"
	client "github.com/cirocosta/ev/sdk/go"
	evapi "github.com/cirocosta/ev/sdk/go/api"
	"github.com/cirocosta/ev/sdk/go/event"
)

const voiceUsage = "usage: /voice [status|mute|unmute|off]"

// voiceView is what the terminal knows of the local server's voice,
// which owns the microphone whatever machine the session runs on.
type voiceView struct {
	state evapi.VoiceState
	// partial is the line being spoken now, empty between lines.
	partial string
	// following is set while a stream of the voice's frames runs.
	following bool
}

// voiceCommand runs /voice: start voice on this session, or say how it
// stands when it already talks to it; or status, mute, unmute, off.
func (s *attachment) voiceCommand(args []string) {
	switch {
	case len(args) > 1:
		s.ui.print("ev: %s\n", voiceUsage)
	case len(args) == 0 && s.voiceHere():
		s.ui.print("ev: %s\n", s.voiceLine())
	case len(args) == 0:
		s.controlVoice(evapi.VoiceControl{
			Action: evapi.VoiceActionStart, Machine: s.ui.target.name, Session: s.id,
		})
	case args[0] == "status":
		s.ui.print("ev: %s\n", s.voiceLine())
	case args[0] == "mute" || args[0] == "unmute":
		s.controlVoice(evapi.VoiceControl{Action: args[0]})
	case args[0] == "off" || args[0] == "stop":
		s.controlVoice(evapi.VoiceControl{Action: evapi.VoiceActionStop})
	default:
		s.ui.print("ev: %s\n", voiceUsage)
	}
}

// controlVoice asks the local server, which it starts when none runs, and
// follows its voice from then on.
func (s *attachment) controlVoice(c evapi.VoiceControl) {
	var (
		local *client.Client
		state evapi.VoiceState
	)
	s.async(func() (err error) {
		if local, err = s.ui.app.local(s.ctx); err != nil {
			return err
		}
		state, err = local.ControlVoice(s.ctx, c)
		return err
	}, func(err error) {
		if err != nil {
			s.ui.print("ev: voice: %v\n", err)
			return
		}
		s.onVoiceState(state)
		s.followVoice(local)
		switch c.Action {
		case evapi.VoiceActionStart:
			s.ui.print("ev: voice connecting; speak once it is live. " +
				"Approvals stay typed. /voice off ends it\n")
		case evapi.VoiceActionMute, evapi.VoiceActionUnmute:
			s.ui.print("ev: voice microphone %sd\n", c.Action)
		}
	})
}

// followVoice streams the local server's voice frames to the terminal
// goroutine, reconnecting until the attachment ends or the server has no
// voice.
func (s *attachment) followVoice(local *client.Client) {
	if s.voice.following {
		return
	}
	s.voice.following = true
	go func() {
		defer s.post(func() { s.voice.following = false })
		s.streamVoice(local)
	}()
}

// streamVoice follows the voice until the attachment ends or the server
// refuses the stream.
func (s *attachment) streamVoice(local *client.Client) {
	deliver := func(f evapi.VoiceFrame) error {
		s.post(func() { s.onVoice(f) })
		return nil
	}
	for s.ctx.Err() == nil {
		var refused *client.Error
		if errors.As(local.FollowVoice(s.ctx, deliver), &refused) || !retryable(s.ctx) {
			return
		}
	}
}

// retryable waits a moment before another connection, unless ctx ends.
func retryable(ctx context.Context) bool {
	select {
	case <-time.After(time.Second):
		return true
	case <-ctx.Done():
		return false
	}
}

// watchVoice follows the voice of a local server that already runs, so
// that an attach shows voice started elsewhere.
func (s *attachment) watchVoice() {
	if s.ui.target.name != "" {
		return
	}
	local := s.ui.app.socketClient()
	s.async(func() error {
		_, err := local.VoiceState(s.ctx)
		return err
	}, func(err error) {
		if err == nil {
			s.followVoice(local)
		}
	})
}

func (s *attachment) onVoice(f evapi.VoiceFrame) {
	switch f.Type {
	case evapi.VoiceFrameState:
		if f.State != nil {
			s.onVoiceState(*f.State)
		}
	case evapi.VoiceFrameTranscript:
		s.voice.partial = ""
		if !f.Final {
			who := "you"
			if f.Role == event.VoiceAssistant {
				who = "voice"
			}
			s.voice.partial = who + ": " + strings.TrimSpace(term.Sanitize(f.Text))
		}
	default:
		return
	}
	s.drawStatus()
}

// onVoiceState keeps the new state and says what changed for this
// session.
func (s *attachment) onVoiceState(next evapi.VoiceState) {
	prev := s.voice.state
	s.voice.state = next
	if next.Status != evapi.VoiceStatusLive && next.Status != evapi.VoiceStatusMuted {
		s.voice.partial = ""
	}
	if line := voiceChange(prev, next, s.id); line != "" {
		s.ui.print("ev: %s\n", line)
	}
	s.drawStatus()
}

// voiceChange describes a change of the voice that matters to session id,
// empty when none does.
func voiceChange(prev, next evapi.VoiceState, id string) string {
	here, was := next.Session == id, prev.Session == id
	switch {
	case next.Status == prev.Status && here == was:
		return ""
	case here && next.Status == evapi.VoiceStatusLive && prev.Status == evapi.VoiceStatusConnecting:
		return "voice live; speak to the session. /voice mute pauses the microphone"
	case here && next.Status == evapi.VoiceStatusError:
		return "voice stopped: " + next.Error
	case was && !here && next.Status == evapi.VoiceStatusConnecting:
		return "voice moved to session " + event.Short(next.Session)
	case was && next.Status == evapi.VoiceStatusOff && next.Error != "":
		return "voice ended: " + next.Error
	case was && next.Status == evapi.VoiceStatusOff:
		return "voice off; the session's work is unchanged"
	}
	return ""
}

// voiceHere reports whether voice talks to this session now.
func (s *attachment) voiceHere() bool {
	st := s.voice.state
	return st.Session == s.id && (st.Status == evapi.VoiceStatusConnecting ||
		st.Status == evapi.VoiceStatusLive || st.Status == evapi.VoiceStatusMuted)
}

// voiceLine says how voice stands, for /voice status.
func (s *attachment) voiceLine() string {
	st := s.voice.state
	switch {
	case s.voiceHere():
		return voiceStatus(st, s.ui.target.name != "")
	case st.Status == evapi.VoiceStatusOff || st.Status == "":
		return "voice off; /voice starts it on this session"
	case st.Status == evapi.VoiceStatusError:
		return "voice stopped: " + st.Error
	}
	return "voice talks to session " + event.Short(st.Session) + "; /voice moves it here"
}

// voiceStatus is the quiet status of live voice, such as "Voice live on
// xps . muted"; the machine shows when the session runs elsewhere.
func voiceStatus(st evapi.VoiceState, remote bool) string {
	text := "Voice live"
	if st.Status == evapi.VoiceStatusConnecting {
		text = "Voice connecting"
	}
	if remote && st.Machine != "" {
		text += " on " + st.Machine
	}
	if st.Status == evapi.VoiceStatusMuted {
		text += " . muted"
	}
	return text
}

// voiceStatusRow is the voice part of the status row, empty unless voice
// talks to this session.
func (s *attachment) voiceStatusRow() string {
	if !s.voiceHere() {
		return ""
	}
	text := voiceStatus(s.voice.state, s.ui.target.name != "")
	if s.voice.partial != "" {
		text += " . " + clip(s.voice.partial, 60)
	}
	return text
}

// clip cuts text to n runes, marking the cut.
func clip(text string, n int) string {
	runes := []rune(text)
	if len(runes) <= n {
		return text
	}
	return "..." + string(runes[len(runes)-n:])
}
