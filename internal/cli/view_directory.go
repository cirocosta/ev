package cli

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

type viewDirectory struct {
	cwd    string
	resume string
}

// parseViewDirectory leaves the viewer's own commands untouched. Use
// ./open or -- open for a directory whose name is a viewer command.
func (a *app) parseViewDirectory(args []string) (*viewDirectory, error) {
	if len(args) == 0 {
		return nil, nil
	}
	switch args[0] {
	case "open", "settings", "sessions", "dump", "perf":
		return nil, nil
	}
	launch := &viewDirectory{}
	rest, err := a.parse("view", args, nil, func(flags *flag.FlagSet) {
		flags.Func(
			"resume",
			"existing local session id or unique prefix",
			launch.setResume,
		)
	})
	if err != nil {
		return nil, err
	}
	if len(rest) != 1 || rest[0] == "" {
		return nil, errors.New("use ev view DIR [--resume SESSION_ID] to open a directory session")
	}
	launch.cwd, err = filepath.Abs(rest[0])
	if err != nil {
		return nil, err
	}
	if info, err := os.Stat(launch.cwd); err != nil || !info.IsDir() {
		return nil, fmt.Errorf(
			"%q is not an existing directory; choose a directory for ev view",
			launch.cwd,
		)
	}
	return launch, nil
}

func (launch *viewDirectory) setResume(value string) error {
	if value == "" || len(value) > 32 || strings.Trim(value, "0123456789abcdef") != "" {
		return errors.New("--resume requires a lowercase hexadecimal session id or unique prefix")
	}
	launch.resume = value
	return nil
}

// viewSession uses only the local endpoint. In particular, resume must
// not search other machines or create when the requested id is absent.
func (a *app) viewSession(
	ctx context.Context,
	c *client.Client,
	launch *viewDirectory,
) (session.Info, error) {
	if launch.resume != "" {
		info, err := a.find(ctx, target{client: c}, &options{}, launch.resume)
		if err != nil {
			return session.Info{}, err
		}
		return info, checkViewDirectory(info, launch.cwd)
	}
	request := server.CreateRequest{ID: event.NewID(), Cwd: launch.cwd, Env: os.Environ()}
	info, err := c.Create(ctx, request)
	if err == nil && info.ID != request.ID {
		err = errors.New("the server returned a different session id")
	}
	if err == nil {
		err = checkViewDirectory(info, launch.cwd)
	}
	if err != nil {
		return session.Info{}, fmt.Errorf(
			"could not confirm session %s in %q: %w; check ev sessions before retrying; if it exists, use ev view with the original directory and --resume %s",
			request.ID,
			launch.cwd,
			err,
			request.ID,
		)
	}
	return info, nil
}

func checkViewDirectory(info session.Info, cwd string) error {
	if !event.ValidID(info.ID) {
		return errors.New("the server returned an invalid session id")
	}
	requested, err := os.Stat(cwd)
	if err != nil {
		return fmt.Errorf("cannot read requested directory %q: %w", cwd, err)
	}
	recorded, err := os.Stat(info.Cwd)
	if err != nil {
		return fmt.Errorf("cannot read session directory %q: %w", info.Cwd, err)
	}
	if !recorded.IsDir() || !os.SameFile(requested, recorded) {
		return fmt.Errorf(
			"session %s uses directory %q, not %q; resume with its directory",
			info.ID,
			info.Cwd,
			cwd,
		)
	}
	return nil
}
