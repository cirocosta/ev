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
		return errors.New("dictation is started by ev-view; hold left Option+Space in its composer")
	}
	client := &transcription.Client{Auth: dictationTokens{
		llm.NewCodexCredentials(a.paths.ConfigDir, a.paths.CodexHome),
	}}
	return dictate.Run(ctx, a.io.In, a.io.Out, client)
}

type dictationTokens struct{ codex *llm.CodexCredentials }

func (t dictationTokens) Credentials(
	ctx context.Context,
	force bool,
) (transcription.Credentials, error) {
	token, account, err := t.codex.Get(ctx, force)
	return transcription.Credentials{Token: token, AccountID: account}, err
}
