//go:build linux && cowexperiment

package project

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"testing"
	"time"

	containerd "github.com/containerd/containerd/v2/client"
	"github.com/containerd/containerd/v2/core/snapshots"
)

// TestCOWOwnedDaemonRestart owns a second daemon, including its root/state and
// socket. It never restarts the worker's shared containerd service.
func TestCOWOwnedDaemonRestart(t *testing.T) {
	if os.Getenv("EV_COW_EXPERIMENT") != "1" {
		t.Skip("privileged disposable-worker experiment")
	}
	if os.Geteuid() != 0 {
		t.Fatal("daemon experiment requires root")
	}
	directory, err := os.MkdirTemp("", "ev-cow-daemon-")
	if err != nil {
		t.Fatal(err)
	}
	daemon := &cowOwnedDaemon{t: t, directory: directory}
	var lab *cowLab
	t.Cleanup(func() {
		if err := daemon.stop(); err != nil {
			t.Error(err)
			return
		}
		if lab != nil && lab.cleanupFailed {
			t.Logf("retain daemon files at %s", directory)
			return
		}
		if err := os.RemoveAll(directory); err != nil {
			t.Error(err)
		}
	})
	daemon.start()
	lab = newCOWLabAt(t, filepath.Join(directory, "containerd.sock"))
	lab.prepare("ready", "")
	path, done := lab.mounted("ready")
	lab.check(
		os.WriteFile(filepath.Join(path, "file"), []byte("dirty across daemon restart"), 0o600),
	)
	lab.check(syncTree(path))
	done()
	lab.check(daemon.stop())
	daemon.start()
	lab.check(cowWaitClientReady(lab.ctx, lab.client))
	// reopening by identity must preserve the active snapshot and dirty bytes;
	// no materializer or Prepare is called after the daemon restarts.
	lab.stat("ready", snapshots.KindActive, "")
	path, done = lab.mounted("ready")
	assertCOWFile(t, path, "file", "dirty across daemon restart")
	done()
	t.Log("owned containerd restart retained active snapshot and dirty data")
}

type cowOwnedDaemon struct {
	t         *testing.T
	directory string
	cmd       *exec.Cmd
	exited    chan error
	log       *os.File
}

func (d *cowOwnedDaemon) start() {
	d.t.Helper()
	config := filepath.Join(d.directory, "config.toml")
	if err := os.WriteFile(
		config,
		[]byte(
			"version = 3\ndisabled_plugins = [\"io.containerd.cri.v1.images\", \"io.containerd.cri.v1.runtime\"]\n",
		),
		0o600,
	); err != nil {
		d.t.Fatal(err)
	}
	log, err := os.OpenFile(
		filepath.Join(d.directory, "daemon.log"),
		os.O_CREATE|os.O_WRONLY|os.O_APPEND,
		0o600,
	)
	if err != nil {
		d.t.Fatal(err)
	}
	d.log = log
	socket := filepath.Join(d.directory, "containerd.sock")
	d.cmd = exec.Command(
		"containerd",
		"--config",
		config,
		"--root",
		filepath.Join(d.directory, "root"),
		"--state",
		filepath.Join(d.directory, "state"),
		"--address",
		socket,
	)
	d.cmd.Stdout = log
	d.cmd.Stderr = log
	if err := d.cmd.Start(); err != nil {
		_ = log.Close()
		d.cmd = nil
		d.t.Fatal(err)
	}
	d.exited = make(chan error, 1)
	cmd := d.cmd
	go func() { d.exited <- cmd.Wait() }()
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	c, err := containerd.New(socket, containerd.WithTimeout(time.Second))
	if err != nil {
		d.t.Fatal(err)
	}
	defer func() { _ = c.Close() }()
	if err := cowWaitClientReady(ctx, c); err != nil {
		d.t.Fatal(err)
	}
}

func (d *cowOwnedDaemon) stop() error {
	if d.cmd == nil {
		return nil
	}
	err := d.cmd.Process.Signal(syscall.SIGTERM)
	select {
	case result := <-d.exited:
		err = errors.Join(err, result)
	case <-time.After(5 * time.Second):
		err = errors.Join(err, d.cmd.Process.Kill())
		select {
		case result := <-d.exited:
			err = errors.Join(err, result)
		case <-time.After(5 * time.Second):
			return errors.Join(
				err,
				errors.New("owned daemon did not exit after SIGKILL; retain its files"),
			)
		}
	}
	err = errors.Join(err, d.log.Close())
	d.cmd = nil
	return err
}

func cowWaitClientReady(parent context.Context, c *containerd.Client) error {
	ctx, cancel := context.WithTimeout(parent, 15*time.Second)
	defer cancel()
	for {
		probe, cancel := context.WithTimeout(ctx, 100*time.Millisecond)
		_, err := c.Version(probe)
		cancel()
		if err == nil {
			return nil
		}
		select {
		case <-ctx.Done():
			return errors.Join(ctx.Err(), err)
		case <-time.After(20 * time.Millisecond):
		}
	}
}
