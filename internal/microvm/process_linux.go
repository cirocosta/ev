//go:build linux && amd64

package microvm

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"time"
)

// Start boots a fresh Firecracker process against existing disks. Success
// means InstanceStart was accepted; the caller must verify guest readiness.
// The context owns process lifetime. Any startup failure kills and joins the
// child before returning. The runtime retains disks across Close.
func Start(ctx context.Context, c Config) (*Runtime, error) {
	return start(ctx, c, nil)
}

// StartPrepared uses the supplied asset handles and checks recorded disk
// identities on the actual locked descriptors. Asset paths are not reopened.
// The context owns process lifetime, as with Start.
func StartPrepared(ctx context.Context, c Config, p Prepared) (*Runtime, error) {
	return start(ctx, c, &p)
}

func start(ctx context.Context, c Config, prepared *Prepared) (*Runtime, error) {
	if err := c.check(); err != nil {
		return nil, err
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	files, err := openLaunchFiles(c, prepared)
	if err != nil {
		return nil, err
	}
	defer closeFiles(files)
	if err := runtimeDirectory(c.RuntimeDir); err != nil {
		return nil, err
	}
	r, err := launch(ctx, c, c.RuntimeDir, files)
	if err != nil {
		return nil, errors.Join(err, removeEndpoints(c.RuntimeDir))
	}
	if err := r.boot(ctx, c); err != nil {
		return nil, errors.Join(err, r.Close())
	}
	return r, nil
}

func openLaunchFiles(c Config, prepared *Prepared) ([]*os.File, error) {
	if prepared != nil {
		return openPrepared(c, *prepared)
	}
	return openFiles(c)
}

func runtimeDirectory(dir string) error {
	// vsock may append a port suffix to its Unix socket path.
	if len(filepath.Join(dir, "vsock_4294967295")) >= 108 {
		return errors.New("microVM socket path is too long; use a shorter runtime directory")
	}
	// exclusive creation fences stale or concurrent incarnations. Only the
	// durable coordinator may reconcile a directory left by an earlier start.
	return os.Mkdir(dir, 0o700)
}

func launch(ctx context.Context, c Config, dir string, files []*os.File) (*Runtime, error) {
	processCtx, cancel := context.WithCancel(ctx)
	cmd := exec.CommandContext(
		processCtx,
		c.Executable,
		"--id",
		c.ID,
		"--api-sock",
		filepath.Join(dir, "api"),
	)
	// exec after child descriptor mapping, retaining the original argv[0].
	cmd.Path = "/proc/self/fd/6"
	cmd.Dir = dir
	cmd.Env = []string{"LANG=C"}
	cmd.ExtraFiles = files
	if c.Log != nil {
		cmd.Stdout, cmd.Stderr = c.Log, c.Log
	}
	r := &Runtime{cmd: cmd, cancel: cancel, done: make(chan struct{}), dir: dir}
	cmd.Cancel = func() error {
		err := cmd.Process.Kill()
		if err == nil {
			r.killed.Store(true)
		}
		return err
	}
	if err := cmd.Start(); err != nil {
		cancel()
		return nil, fmt.Errorf("start Firecracker: %w", err)
	}
	go func() { r.waitErr = cmd.Wait(); close(r.done) }()
	return r, nil
}

func (r *Runtime) boot(ctx context.Context, c Config) error {
	ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	api := newAPI(filepath.Join(r.dir, "api"))
	defer api.client.CloseIdleConnections()
	if err := r.awaitAPI(ctx, api, c.ID); err != nil {
		return err
	}
	return api.configure(ctx, c, filepath.Join(r.dir, "vsock"))
}

func (r *Runtime) awaitAPI(ctx context.Context, api *apiClient, id string) error {
	ticker := time.NewTicker(10 * time.Millisecond)
	defer ticker.Stop()
	for {
		info, err := api.info(ctx)
		if err == nil {
			return info.check(id)
		}
		select {
		case <-ctx.Done():
			return fmt.Errorf("wait for Firecracker API: %w", ctx.Err())
		case <-r.done:
			return errors.Join(
				errors.New("the Firecracker process exited before API readiness; inspect its log"),
				r.waitErr,
			)
		case <-ticker.C:
		}
	}
}

func (r *Runtime) exitError() error {
	var exit *exec.ExitError
	if r.killed.Load() && errors.As(r.waitErr, &exit) {
		if status, ok := exit.Sys().(syscall.WaitStatus); ok && status.Signaled() &&
			status.Signal() == syscall.SIGKILL {
			return nil
		}
	}
	return r.waitErr
}
