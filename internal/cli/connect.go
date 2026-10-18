package cli

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"time"

	"github.com/cirocosta/gx/internal/client"
	"github.com/cirocosta/gx/internal/server"
	"github.com/cirocosta/gx/internal/session"
)

const startTimeout = 10 * time.Second

// target is a connected server.
type target struct {
	client *client.Client
	// name is the remote name, empty for the local server.
	name string
}

func (t target) label() string {
	if t.name == "" {
		return "local server"
	}
	return t.name
}

// connect returns the server that o names.
func (a *app) connect(ctx context.Context, o *options) (target, error) {
	if o == nil || o.remote == "" {
		c, err := a.local(ctx)
		return target{client: c}, err
	}
	file, err := a.paths.loadRemotes()
	if err != nil {
		return target{}, err
	}
	name := o.remote
	if name == "default" {
		name = file.Default
	}
	r, ok := file.Remotes[name]
	if !ok {
		return target{}, fmt.Errorf(
			"no remote %q; add one with: gx remote add NAME --url URL",
			o.remote,
		)
	}
	c, err := client.Remote(r.URL, r.Token)
	if err != nil {
		return target{}, err
	}
	info, err := c.Info(ctx)
	if err != nil {
		return target{}, fmt.Errorf("remote %s: %w", name, err)
	}
	if info.API != server.API {
		return target{}, fmt.Errorf(
			"remote %s speaks API %d, this gx speaks %d",
			name,
			info.API,
			server.API,
		)
	}
	return target{client: c, name: name}, nil
}

// local returns a client of the local server, starting it when none runs,
// and replacing one that runs another build while it has no running turn.
func (a *app) local(ctx context.Context) (*client.Client, error) {
	c := a.socketClient()
	info, err := c.Info(ctx)
	switch {
	case err == nil && info.API == server.API && info.Build == a.build:
		return c, nil
	case err == nil && !a.replaceable(ctx, c):
		if info.API != server.API {
			return nil, errors.New(
				"the local server runs an incompatible gx; stop it with: gx stop",
			)
		}
		return c, nil
	case err == nil:
		if err := a.stopLocal(ctx, c); err != nil {
			return nil, err
		}
	case !errors.Is(err, syscall.ENOENT) && !errors.Is(err, syscall.ECONNREFUSED):
		return nil, err
	}
	if err := a.spawn(); err != nil {
		return nil, err
	}
	return c, a.waitLocal(ctx, c)
}

// replaceable reports whether the local server runs no turn, so that
// restarting it interrupts nothing.
func (a *app) replaceable(ctx context.Context, c *client.Client) bool {
	infos, err := c.List(ctx)
	if err != nil {
		return false
	}
	for _, info := range infos {
		if info.Status == session.StatusRunning || info.Status == session.StatusApproval {
			return false
		}
	}
	return true
}

func (a *app) stopLocal(ctx context.Context, c *client.Client) error {
	if err := c.Shutdown(ctx); err != nil {
		return err
	}
	deadline := time.Now().Add(startTimeout)
	for time.Now().Before(deadline) {
		if _, err := c.Info(ctx); err != nil {
			return nil
		}
		time.Sleep(50 * time.Millisecond)
	}
	return errors.New("the local server did not stop")
}

// spawn starts `gx serve` detached from this terminal.
func (a *app) spawn() error {
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	logFile, err := os.OpenFile(a.paths.log(), os.O_WRONLY|os.O_CREATE|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	defer func() { _ = logFile.Close() }()
	cmd := exec.Command(exe, "serve")
	cmd.Dir = filepath.Dir(a.paths.State)
	cmd.Stdout, cmd.Stderr = logFile, logFile
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	if err := cmd.Start(); err != nil {
		return err
	}
	return cmd.Process.Release()
}

func (a *app) waitLocal(ctx context.Context, c *client.Client) error {
	deadline := time.Now().Add(startTimeout)
	for {
		_, err := c.Info(ctx)
		if err == nil {
			return nil
		}
		if time.Now().After(deadline) {
			return fmt.Errorf("the local server did not start; see %s: %w", a.paths.log(), err)
		}
		select {
		case <-time.After(50 * time.Millisecond):
		case <-ctx.Done():
			return ctx.Err()
		}
	}
}
