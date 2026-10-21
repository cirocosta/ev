package cli

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
)

const viewerName = "ev-view"

// view starts ev-view, the native session viewer. The viewer never starts
// a server, so view makes sure the local one runs first. The window runs
// detached from the terminal; ev-view's printing commands, such as
// `ev view sessions`, run in the foreground. The app bundle passes
// --exec: the viewer then replaces this process, so macOS keeps the
// launched app's process, and a compatible server of another build is
// kept rather than replaced by the bundle's.
func (a *app) view(ctx context.Context, args []string) error {
	replace := len(args) > 0 && args[0] == "--exec"
	if replace {
		args = args[1:]
	}
	exe, _ := os.Executable()
	path, err := findViewer(exe, exec.LookPath)
	if err != nil {
		return err
	}
	if _, err := a.localServer(ctx, !replace); err != nil {
		return fmt.Errorf("cannot start the local server for %s: %w", viewerName, err)
	}
	if replace {
		if err := syscall.Exec(path, append([]string{path}, args...), os.Environ()); err != nil {
			return fmt.Errorf("cannot start %s: %w", viewerName, err)
		}
	}
	cmd := exec.CommandContext(ctx, path, args...)
	if !opensWindow(args) {
		cmd.Stdin, cmd.Stdout, cmd.Stderr = a.io.In, a.io.Out, a.io.Err
		return cmd.Run()
	}
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	if err := cmd.Start(); err != nil {
		return fmt.Errorf("cannot start %s: %w", viewerName, err)
	}
	return cmd.Process.Release()
}

// opensWindow reports whether ev-view's arguments open its window rather
// than print.
func opensWindow(args []string) bool {
	return len(args) == 0 || args[0] == "open"
}

// findViewer looks for ev-view next to the ev executable, where
// `make view-install` puts it, then on PATH.
func findViewer(exe string, lookPath func(string) (string, error)) (string, error) {
	if exe != "" {
		if resolved, err := filepath.EvalSymlinks(exe); err == nil {
			exe = resolved
		}
		beside := filepath.Join(filepath.Dir(exe), viewerName)
		if executable(beside) {
			return beside, nil
		}
	}
	if path, err := lookPath(viewerName); err == nil {
		return path, nil
	}
	return "", errNoViewer
}

var errNoViewer = errors.New(
	"ev-view is not installed; run `make view-install` in the ev repository " +
		"(it needs Rust: https://rustup.rs)",
)

func executable(path string) bool {
	info, err := os.Stat(path)
	return err == nil && info.Mode().IsRegular() && info.Mode()&0o111 != 0
}
