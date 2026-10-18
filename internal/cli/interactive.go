package cli

import (
	"context"
	"errors"
	"os"

	"golang.org/x/term"

	"github.com/cirocosta/gx/internal/client"
)

func (a *app) interactive(ctx context.Context, args []string) error {
	if len(args) > 0 {
		return a.ask(ctx, args)
	}
	return errors.New("interactive sessions are not implemented yet")
}

func (a *app) resume(context.Context, []string) error {
	return errors.New("resume is not implemented yet")
}

func (a *app) socketClient() *client.Client {
	return client.Socket(a.paths.socket())
}

func isTerminal(f *os.File) bool {
	return f != nil && term.IsTerminal(int(f.Fd()))
}
