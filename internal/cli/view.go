package cli

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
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
	launch, err := a.parseViewDirectory(args)
	if err != nil {
		return err
	}
	exe, _ := os.Executable()
	path, err := findViewer(exe, exec.LookPath)
	if err != nil {
		return err
	}
	// the viewer diagnoses malformed dump arguments without starting a server.
	if len(args) > 0 && args[0] == "dump" && !liveDump(args[1:]) {
		return a.startViewer(ctx, path, args, replace)
	}
	c, err := a.localServer(ctx, !replace)
	if err != nil {
		return fmt.Errorf("cannot start the local server for %s: %w", viewerName, err)
	}
	if launch != nil {
		info, err := a.viewSession(ctx, c, launch)
		if err != nil {
			return err
		}
		_, _ = fmt.Fprintf(a.io.Out, "ev session %s on local | %s\n", info.ID, info.Cwd)
		args = []string{"open", "--local", info.ID}
	}
	return a.startViewer(ctx, path, args, replace)
}

// liveDump recognizes the live forms that need discovery. The viewer still
// owns validation and diagnostics; unknown or malformed forms run offline.
func liveDump(args []string) bool {
	rest := slices.Clone(args)
	if separator := slices.Index(rest, "--"); separator >= 0 {
		if separator != len(rest)-2 || strings.HasPrefix(rest[separator+1], "-") {
			return false
		}
		rest = slices.Delete(rest, separator, separator+1)
	}
	if full := slices.Index(rest, "--full"); full >= 0 {
		rest = slices.Delete(rest, full, full+1)
	}
	live := slices.Index(rest, "--live")
	if live < 0 {
		return false
	}
	rest = slices.Delete(rest, live, live+1)
	return len(rest) == 1 && rest[0] != "" && !strings.HasPrefix(rest[0], "-")
}

// startViewer runs ev-view with args: in place of this process when
// replace, else detached for a window or in the foreground to print.
func (a *app) startViewer(ctx context.Context, path string, args []string, replace bool) error {
	// the viewer and client must resolve the same socket, even when the
	// invoking shell gave relative paths or no EV_STATE.
	env := append(os.Environ(),
		"EV_STATE="+a.paths.State, "EV_HOME="+a.paths.ConfigDir, "CODEX_HOME="+a.paths.CodexHome,
	)
	// local helpers, such as dictation, use this ev even when ev-view was
	// found on PATH.
	if exe, err := os.Executable(); err == nil {
		env = append(env, "EV_BIN="+exe)
	}
	if replace {
		if err := syscall.Exec(path, append([]string{path}, args...), env); err != nil {
			return fmt.Errorf("cannot start %s: %w", viewerName, err)
		}
	}
	cmd := exec.CommandContext(ctx, path, args...)
	cmd.Env = env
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
	if len(args) == 0 {
		return true
	}
	switch args[0] {
	case "sessions", "dump", "perf":
		return false
	default:
		return true
	}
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
