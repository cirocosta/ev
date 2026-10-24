package cli

import (
	"context"
	"errors"
	"slices"
)

// dictate is a local helper, never a request to the selected session's server.
func (a *app) dictate(ctx context.Context, args []string) error {
	if !slices.Equal(args, []string{"--stdio"}) {
		return errors.New("dictation is started by ev-view; hold left Option-Space in its composer")
	}
	if a.host.Dictate == nil {
		return missingHost("dictation")
	}
	return a.host.Dictate(ctx, a.localContext())
}
