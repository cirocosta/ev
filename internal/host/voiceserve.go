package host

import (
	"context"
	"encoding/json"
	"errors"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/providerconfig"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/voice"
	"github.com/cirocosta/ev/internal/voice/attach"
	"github.com/cirocosta/ev/internal/voice/audio"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

// voiceOwner runs the server's voice. EV_VOICE picks the voice;
// EV_VOICE_INPUT and EV_VOICE_OUTPUT select test audio instead of the
// microphone and speaker.
func (a *app) voiceOwner(
	manager *session.Manager,
	results *routine.Store,
	settings *providerconfig.Store,
) *attach.Owner {
	self := client.Socket(a.paths.socket(), "voice")
	return attach.New(attach.Config{
		Sessions: manager,
		Labels:   func(id string) *event.Label { return sessionLabel(manager, results, id) },
		Self: func(ctx context.Context) string {
			info, err := self.Info(ctx)
			if err != nil {
				return ""
			}
			return info.Name
		},
		Machines: func(ctx context.Context) ([]server.Machine, error) {
			machines, err := self.Machines(ctx)
			if client.IsCode(err, server.CodeNotFound) {
				return nil, errors.New("this server serves no tailnet")
			}
			return machines, err
		},
		Resolve: func() (realtime.TokenSource, string, error) {
			assignment, err := serviceAudio(settings, "realtime")
			if err != nil {
				return nil, "", err
			}
			return voice.CodexTokens{
				Codex: llm.NewCodexCredentials(a.paths.ConfigDir, a.paths.CodexHome),
			}, assignment.Voice, nil
		},
		Audio: audio.Config{
			Input:  a.io.Getenv("EV_VOICE_INPUT"),
			Output: a.io.Getenv("EV_VOICE_OUTPUT"),
		},
		UserAgent: "cirocosta/ev/" + a.version,
	})
}

// sessionLabel prefers the accepted root projection over legacy routine data.
func sessionLabel(manager *session.Manager, results *routine.Store, id string) *event.Label {
	if info, err := manager.Describe(id); err == nil && info.Label != nil {
		return info.Label
	}
	return storedLabel(results, id)
}

// storedLabel returns what the old label routine wrote of session id.
func storedLabel(results *routine.Store, id string) *event.Label {
	result, err := results.Get(routine.LabelName, id)
	if err != nil || result == nil || len(result.Data) == 0 {
		return nil
	}
	var label event.Label
	if json.Unmarshal(result.Data, &label) != nil {
		return nil
	}
	return &label
}
