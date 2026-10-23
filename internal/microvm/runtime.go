package microvm

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"sync"
	"sync/atomic"
)

// Runtime owns a child until Wait completes. A supervisor must retain this
// object; dropping it does not stop a VM or release the child's disk locks.
type Runtime struct {
	cmd       *exec.Cmd
	cancel    context.CancelFunc
	done      chan struct{}
	dir       string
	killed    atomic.Bool
	waitErr   error // published by closing done
	closeOnce sync.Once
	closeErr  error
}

// PID identifies the owned child while it is alive. It is not sufficient
// evidence for adoption or termination after supervisor restart.
func (r *Runtime) PID() int { return r.cmd.Process.Pid }

// Directory contains this incarnation's private API and vsock endpoints.
func (r *Runtime) Directory() string { return r.dir }

// Done closes after the child is reaped, including during canceled startup.
func (r *Runtime) Done() <-chan struct{} { return r.done }

// Wait joins the single process waiter and returns its actual exit result.
func (r *Runtime) Wait() error {
	<-r.done
	return r.waitErr
}

// Close kills and reaps the child before removing its runtime endpoints.
// It is safe to call concurrently. This is forced teardown, not a clean guest
// shutdown or a promise that retained filesystem writes were flushed.
func (r *Runtime) Close() error {
	r.closeOnce.Do(func() {
		r.cancel()
		<-r.done
		r.closeErr = errors.Join(r.exitError(), removeEndpoints(r.dir))
	})
	return r.closeErr
}

func removeEndpoints(dir string) error {
	var err error
	for _, name := range []string{"api", "vsock"} {
		if e := os.Remove(filepath.Join(dir, name)); e != nil && !os.IsNotExist(e) {
			err = errors.Join(err, e)
		}
	}
	// do not recursively remove an unexpected file, socket or backing store.
	return errors.Join(err, os.Remove(dir))
}
