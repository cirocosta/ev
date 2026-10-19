package voice

import (
	"context"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

// CodexTokens adapts ev's Codex subscription login to the realtime
// transport.
type CodexTokens struct{ Codex *llm.CodexCredentials }

var _ realtime.TokenSource = CodexTokens{}

// Credentials returns the subscription token and account.
func (c CodexTokens) Credentials(ctx context.Context, force bool) (realtime.Credentials, error) {
	token, account, err := c.Codex.Get(ctx, force)
	return realtime.Credentials{Token: token, AccountID: account}, err
}
