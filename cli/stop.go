package cli

import (
	"context"
	"fmt"
)

func (a *app) stop(ctx context.Context, args []string) error {
	if _, err := a.parse("stop", args, nil, nil); err != nil {
		return err
	}
	c := a.socketClient()
	if _, err := c.Info(ctx); err != nil {
		_, err = fmt.Fprintln(a.io.Err, "ev: no local server is running")
		return err
	}
	return a.stopLocal(ctx, c)
}
