//go:build linux && cowexperiment

package project

import (
	"context"
	"os"
	"path/filepath"
	"syscall"
	"testing"
	"time"

	containerd "github.com/containerd/containerd/v2/client"
	"github.com/containerd/containerd/v2/pkg/cio"
	"github.com/containerd/containerd/v2/pkg/namespaces"
	"github.com/containerd/containerd/v2/pkg/oci"
	"github.com/containerd/errdefs"
	"github.com/opencontainers/runtime-spec/specs-go"
)

// pinned public test image, never a default production toolchain.
const cowTestImage = "docker.io/library/alpine@sha256:21f3e19bafab57a9ff7aa9dd571dac72f868370472c10f450cc0416cc1aca553"

func TestCOWRuntimeRootLifetime(t *testing.T) {
	l := newCOWLab(t)
	var image containerd.Image
	measureCOW(t, "image_acquire_unpack", 0, func() {
		var err error
		image, err = l.client.Pull(l.ctx, cowTestImage, containerd.WithPullUnpack,
			containerd.WithPullSnapshotter("overlayfs"))
		l.check(err)
	})
	t.Cleanup(func() {
		if l.cleanupFailed {
			return
		}
		ctx, cancel := l.cleanupContext()
		defer cancel()
		if err := l.client.ImageService().Delete(ctx, cowTestImage); err != nil {
			l.cleanupFailed = true
			t.Error(err)
		}
	})
	l.prepare("workspace", "")
	workspace, _ := l.mounted("workspace")
	l.check(os.WriteFile(filepath.Join(workspace, "file"), []byte("retained"), 0o600))
	l.check(syncTree(workspace))
	measureCOW(t, "runtime_first_write_retire", 0, func() {
		l.run(image, "first", workspace,
			"echo private > /root-only; echo changed > /workspace/file; sync")
	})
	if _, err := l.snaps.Stat(l.ctx, "root-first"); !errdefs.IsNotFound(err) {
		t.Fatalf("private root survived retirement: %v", err)
	}
	assertCOWFile(t, workspace, "file", "changed\n")
	measureCOW(t, "runtime_recreate_retire", 0, func() {
		l.run(image, "second", workspace,
			"test ! -e /root-only && test \"$(cat /workspace/file)\" = changed")
	})
}

func (l *cowLab) run(image containerd.Image, id, workspace, script string) {
	l.t.Helper()
	container, err := l.client.NewContainer(l.ctx, id,
		containerd.WithImage(image), containerd.WithSnapshotter("overlayfs"),
		containerd.WithNewSnapshot("root-"+id, image),
		containerd.WithNewSpec(oci.WithImageConfig(image),
			oci.WithProcessArgs("/bin/sh", "-c", script),
			oci.WithLinuxNamespace(specs.LinuxNamespace{Type: specs.NetworkNamespace}),
			oci.WithMounts([]specs.Mount{{
				Type: "bind", Source: workspace,
				Destination: "/workspace", Options: []string{"rbind", "rw", "nosuid", "nodev"},
			}})))
	l.check(err)
	l.t.Cleanup(func() {
		if l.cleanupFailed {
			return
		}
		ctx, cancel := l.cleanupContext()
		defer cancel()
		if err := container.Delete(
			ctx,
			containerd.WithSnapshotCleanup,
		); err != nil &&
			!errdefs.IsNotFound(err) {
			l.cleanupFailed = true
			l.t.Error(err)
		}
	})
	task, err := container.NewTask(l.ctx, cio.NullIO)
	l.check(err)
	l.t.Cleanup(func() {
		ctx, cancel := l.cleanupContext()
		defer cancel()
		if _, err := task.Delete(
			ctx,
			containerd.WithProcessKill,
		); err != nil &&
			!errdefs.IsNotFound(err) {
			l.cleanupFailed = true
			l.t.Error(err)
		}
	})
	exited, err := task.Wait(l.ctx)
	l.check(err)
	l.check(task.Start(l.ctx))
	select {
	case status := <-exited:
		code, _, err := status.Result()
		l.check(err)
		if code != 0 {
			l.t.Fatalf("container %s exited %d", id, code)
		}
	case <-time.After(10 * time.Second):
		_ = task.Kill(l.ctx, syscall.SIGKILL, containerd.WithKillAll)
		l.t.Fatal("container did not exit")
	}
	_, err = task.Delete(l.ctx)
	l.check(err)
	l.check(container.Delete(l.ctx, containerd.WithSnapshotCleanup))
}

func (l *cowLab) cleanupContext() (context.Context, context.CancelFunc) {
	return context.WithTimeout(namespaces.WithNamespace(context.Background(), l.ns), 15*time.Second)
}
