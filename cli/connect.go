package cli

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"time"

	"github.com/cirocosta/ev/cli/internal/fsutil"
	client "github.com/cirocosta/ev/sdk/go"
	evapi "github.com/cirocosta/ev/sdk/go/api"
)

// serverTimeout bounds how long ev waits for the local server to start or
// stop; a stop waits for background commands to end.
const serverTimeout = 15 * time.Second

// target is a connected server.
type target struct {
	client *client.Client
	// name is the remote name, empty for the local server.
	name string
}

// host names the target's machine in session rows and headers.
func (t target) host() string { return cmp.Or(t.name, "local") }

func (t target) label() string {
	if t.name == "" {
		return "local server"
	}
	return t.name
}

// connect returns the server that o names.
func (a *app) connect(ctx context.Context, o *options) (target, error) {
	if o.remote == "" {
		c, err := a.local(ctx)
		return target{client: c}, err
	}
	if strings.HasPrefix(strings.ToLower(o.remote), "ssh:") {
		return a.tailnetTarget(ctx, o.remote)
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
		return a.tailnetTarget(ctx, name)
	}
	c, err := client.Remote(r.URL, r.Token, a.clientID)
	if err != nil {
		return target{}, err
	}
	if _, err := c.Check(ctx); err != nil {
		return target{}, fmt.Errorf("remote %s: %w", name, err)
	}
	return target{client: c, name: name}, nil
}

// tailnetTarget connects to the ev server of the tailnet machine called
// name; this machine's own name means the local server.
func (a *app) tailnetTarget(ctx context.Context, name string) (target, error) {
	var machines []evapi.Machine
	local, err := a.local(ctx)
	if err == nil {
		machines, err = local.Machines(ctx)
	}
	if err != nil {
		return target{}, fmt.Errorf("no remote %q, and no tailnet to find it in: %w", name, err)
	}
	i := slices.IndexFunc(machines, func(m evapi.Machine) bool { return m.Named(name) })
	if i < 0 {
		return target{}, fmt.Errorf("no machine %q; ev machines lists them", name)
	}
	switch m := machines[i]; {
	case m.Self:
		return target{client: local}, nil
	case m.URL == "" && m.Unix == "":
		return target{}, fmt.Errorf(
			"%s runs no ev server; run any ev command there to start one",
			m.Name,
		)
	default:
		c, err := client.Machine(m, a.clientID)
		return target{client: c, name: m.Name}, err
	}
}

func (a *app) socketClient() *client.Client {
	return client.Socket(a.paths.socket(), a.clientID)
}

// local returns a client of the local server, starting it when none runs.
// A server of another build is replaced while it runs no turn and no
// background command, so that an upgrade interrupts nothing.
func (a *app) local(ctx context.Context) (*client.Client, error) {
	return a.localServer(ctx, true)
}

// localServer is local; without upgrade it keeps a compatible server of
// another build, so a launch from the app bundle never replaces the
// server a terminal started.
func (a *app) localServer(ctx context.Context, upgrade bool) (*client.Client, error) {
	c := a.socketClient()
	if a.host.Serve == nil {
		return connectExisting(ctx, c)
	}
	info, err := c.Info(ctx)
	switch {
	case err == nil && a.keeps(info, upgrade):
		return c, nil
	case err == nil && !a.replaceable(ctx, c):
		if info.API != evapi.API {
			return nil, errors.New(
				"the local server runs an incompatible ev; stop it with: ev stop",
			)
		}
		return c, nil
	case err == nil:
		err = a.restartLocal(ctx, c, info)
	case !errors.Is(err, syscall.ENOENT) && !errors.Is(err, syscall.ECONNREFUSED):
		return nil, err
	default:
		err = a.startLocal(ctx, c)
	}
	if err != nil {
		return nil, err
	}
	return c, nil
}

// a client without server hooks neither owns the server build nor can replace it.
func connectExisting(ctx context.Context, c *client.Client) (*client.Client, error) {
	_, err := c.Check(ctx)
	if errors.Is(err, syscall.ENOENT) || errors.Is(err, syscall.ECONNREFUSED) {
		return nil, missingHost("server startup")
	}
	if err != nil {
		return nil, err
	}
	return c, nil
}

// restartLocal replaces the local server of info with this build, and says
// so: a silent switch hides which code runs the user's sessions.
func (a *app) restartLocal(ctx context.Context, c *client.Client, info evapi.Info) error {
	if a.host.Serve == nil {
		return missingHost("server restart")
	}
	if err := a.stopLocal(ctx, c); err != nil {
		return err
	}
	if err := a.startLocal(ctx, c); err != nil {
		return err
	}
	_, _ = fmt.Fprintf(a.io.Err, "ev: restarted local server: build %s -> %s\n",
		shortBuild(info.Build), shortBuild(a.build))
	return nil
}

// startLocal starts the local server and waits until it answers.
func (a *app) startLocal(ctx context.Context, c *client.Client) error {
	if err := a.spawn(); err != nil {
		return err
	}
	started := func(ctx context.Context) bool { _, err := c.Info(ctx); return err == nil }
	if err := wait(ctx, serverTimeout, started); err != nil {
		return fmt.Errorf("the local server did not start; see %s", a.paths.log())
	}
	return nil
}

// keeps reports whether a running server of info serves as it is: one of
// this build, or without upgrade any of the same API. A dirty build is a
// branch under test: it never replaces a running server on its own; after
// ev stop it starts one.
func (a *app) keeps(info evapi.Info, upgrade bool) bool {
	return info.API == evapi.API && (info.Build == a.build || !upgrade || dirty(a.build))
}

// dirty reports whether build comes from a checkout with local changes.
func dirty(build string) bool { return strings.Contains(build, "-dirty") }

// shortBuild is the version part of a build ID, without the binary's size
// and modification time.
func shortBuild(build string) string {
	parts := strings.Split(build, "-")
	if len(parts) < 3 {
		return build
	}
	return strings.Join(parts[:len(parts)-2], "-")
}

// replaceable reports whether the local server runs no turn and no
// background command.
func (a *app) replaceable(ctx context.Context, c *client.Client) bool {
	infos, err := c.List(ctx)
	if err != nil {
		return false
	}
	for _, info := range infos {
		busy := info.Status == evapi.StatusRunning || evapi.Waiting(info.Status)
		if busy || info.Shells > 0 {
			return false
		}
	}
	return true
}

// restart stops the local server and starts one from this binary. The
// user asked for this build, so it replaces a dirty one too; it refuses
// when a turn or shells would die with the old server.
func (a *app) restart(ctx context.Context, args []string) error {
	if _, err := a.parse("restart", args, nil, nil); err != nil {
		return err
	}
	return a.restartServer(ctx, a.socketClient())
}

// restartServer replaces the local server c with a server of this build.
// Without a local server it starts one, since a fresh server is what a
// restart of nothing running amounts to.
func (a *app) restartServer(ctx context.Context, c *client.Client) error {
	info, err := c.Info(ctx)
	switch {
	case err == nil:
		if !a.replaceable(ctx, c) {
			return errors.New(
				"the local server runs a turn or shells; close them, then run: ev restart",
			)
		}
		return a.restartLocal(ctx, c, info)
	case errors.Is(err, syscall.ENOENT), errors.Is(err, syscall.ECONNREFUSED):
		if err := a.startLocal(ctx, c); err != nil {
			return err
		}
		_, _ = fmt.Fprintf(a.io.Err, "ev: started local server: build %s\n", shortBuild(a.build))
		return nil
	default:
		return err
	}
}

// stopLocal stops the local server and waits until it releases its lock,
// which it holds until its sessions have stopped.
func (a *app) stopLocal(ctx context.Context, c *client.Client) error {
	if err := c.Shutdown(ctx); err != nil {
		return err
	}
	lockFree := func(context.Context) bool { return a.lockFree() }
	if err := wait(ctx, serverTimeout, lockFree); err != nil {
		return errors.New("the local server did not stop")
	}
	return nil
}

// lockFree reports whether no server holds the state directory's lock.
func (a *app) lockFree() bool {
	file, err := fsutil.TryLock(a.paths.lock())
	if err != nil {
		return false
	}
	_ = file.Close()
	return true
}

// wait polls done until it reports true, for at most timeout; done gets
// the bounded context, so a stalled probe ends with it.
func wait(ctx context.Context, timeout time.Duration, done func(context.Context) bool) error {
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	for !done(ctx) {
		select {
		case <-time.After(50 * time.Millisecond):
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	return nil
}

// spawn starts `ev serve` detached from this terminal.
func (a *app) spawn() error {
	if a.host.Serve == nil {
		return missingHost("server startup")
	}
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	logFile, err := os.OpenFile(a.paths.log(), os.O_WRONLY|os.O_CREATE|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	defer func() { _ = logFile.Close() }()
	cmd := a.paths.serve(exe)
	cmd.Stdout, cmd.Stderr = logFile, logFile
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	if err := cmd.Start(); err != nil {
		return err
	}
	// reap the server if it exits while this client runs.
	go func() { _ = cmd.Wait() }()
	return nil
}

// serve returns the command of a server that uses these paths. It runs
// in another directory, so it gets them absolute, not as the client's
// environment may have given them.
func (p paths) serve(exe string) *exec.Cmd {
	cmd := exec.Command(exe, "serve")
	cmd.Dir = filepath.Dir(p.State)
	cmd.Env = append(os.Environ(),
		"EV_STATE="+p.State, "EV_HOME="+p.ConfigDir, "CODEX_HOME="+p.CodexHome,
	)
	return cmd
}
