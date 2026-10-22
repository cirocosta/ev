package cli

import (
	"context"
	"errors"
	"slices"

	"github.com/cirocosta/ev/internal/dictate"
	"github.com/cirocosta/ev/internal/dictate/transcription"
	"github.com/cirocosta/ev/internal/llm"
)

// dictate is a local helper, never a request to the selected session's server.
func (a *app) dictate(ctx context.Context, args []string) error {
	if !slices.Equal(args, []string{"--stdio"}) {
		return errors.New("dictation is started by ev-view; hold left Option-Space in its composer")
	}
	if _, err := serviceAudio(a.serviceStore(), "dictation"); err != nil {
		return err
	}
	// EV_VOICE_INPUT plays a WAV file instead of the microphone, and
	// EV_DICTATION_URL names a loopback fake service, as voice tests do.
	client := &transcription.Client{
		Auth: dictationTokens{
			llm.NewCodexCredentials(a.paths.ConfigDir, a.paths.CodexHome),
		},
		Endpoint: a.io.Getenv("EV_DICTATION_URL"),
	}
	return dictate.Run(ctx, a.io.In, a.io.Out, client, a.io.Getenv("EV_VOICE_INPUT"))
}

type dictationTokens struct{ codex *llm.CodexCredentials }

func (t dictationTokens) Credentials(
	ctx context.Context,
	force bool,
) (transcription.Credentials, error) {
	token, account, err := t.codex.Get(ctx, force)
	return transcription.Credentials{Token: token, AccountID: account}, err
}
