package browser

import (
	"bufio"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	stdruntime "runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

func TestChromeHelper(_ *testing.T) {
	if os.Getenv("EV_CHROME_HELPER") == "escaped" {
		time.Sleep(30 * time.Second)
		os.Exit(0)
	}
	if os.Getenv("EV_CHROME_HELPER") != "1" {
		return
	}
	in := os.NewFile(3, "cdp-in")
	out := os.NewFile(4, "cdp-out")
	if os.Getenv("SPAWN_ESCAPED") == "1" {
		exe, _ := os.Executable()
		child := exec.Command(exe, "-test.run=^TestChromeHelper$")
		child.Env = []string{"EV_CHROME_HELPER=escaped"}
		child.Stderr = os.Stderr
		child.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
		if err := child.Start(); err != nil {
			os.Exit(2)
		}
		_, _ = fmt.Fprintln(out, child.Process.Pid)
		os.Exit(0)
	}
	_, _ = fmt.Fprintln(out, os.Getenv("EXACT_SESSION"))
	_, _ = fmt.Fprintln(out, os.Getenv("PATH"))
	_, _ = fmt.Fprintln(out, strings.Join(os.Args, " "))
	_, _ = fmt.Fprintln(os.Stderr, strings.Repeat("diagnostic", 1000))
	_, _ = bufio.NewReader(in).ReadByte()
	os.Exit(0)
}

func helperChrome(t *testing.T) string {
	t.Helper()
	exe, e := os.Executable()
	if e != nil {
		t.Fatal(e)
	}
	path := filepath.Join(t.TempDir(), "chromium")
	// a script wrapper supplies Go's test selector while preserving Chrome's fd contract.
	data := fmt.Sprintf("#!/bin/sh\nexec %q -test.run=^TestChromeHelper$ -- \"$@\"\n", exe)
	if e = os.WriteFile(path, []byte(data), 0o700); e != nil {
		t.Fatal(e)
	}
	return path
}

func TestChromeSessionEnvironmentAndCleanup(t *testing.T) {
	binary := helperChrome(t)
	env := []string{"PATH=" + filepath.Dir(binary), "EV_CHROME_HELPER=1", "EXACT_SESSION=private"}
	original := append([]string{}, env...)
	p, e := startChrome(t.TempDir(), env)
	if e != nil {
		t.Fatal(e)
	}
	t.Cleanup(func() { _ = p.close() })
	reader := bufio.NewReader(p.input)
	line, e := reader.ReadString('\n')
	if e != nil || line != "private\n" {
		t.Fatalf("env: %q %v", line, e)
	}
	line, _ = reader.ReadString('\n')
	if strings.TrimSpace(line) != filepath.Dir(binary) {
		t.Fatal(line)
	}
	line, _ = reader.ReadString('\n')
	if !strings.Contains(line, "--remote-debugging-pipe") ||
		strings.Contains(line, "--no-sandbox") {
		t.Fatal(line)
	}
	if mock := strings.Contains(
		line,
		"--use-mock-keychain",
	); mock != (stdruntime.GOOS == "darwin") {
		t.Fatalf("disposable macOS Chrome must avoid the login keychain: %s", line)
	}
	if strings.Join(env, "\x00") != strings.Join(original, "\x00") {
		t.Fatal("environment mutated")
	}
	info, e := os.Stat(p.dir)
	if e != nil || info.Mode().Perm() != 0o700 {
		t.Fatalf("profile mode: %v %v", info, e)
	}
	var wg sync.WaitGroup
	for i := 0; i < 5; i++ {
		wg.Go(func() {
			if e := p.close(); e != nil {
				t.Error(e)
			}
		})
	}
	wg.Wait()
	if _, e = os.Stat(p.dir); !os.IsNotExist(e) {
		t.Fatalf("profile retained: %v", e)
	}
	if len(p.diagnostic()) > 4096 {
		t.Fatal("unbounded diagnostics")
	}
}

func TestChromeDiscoveryAndFailure(t *testing.T) {
	binary := helperChrome(t)
	if _, e := chromeExecutable([]string{"EV_BROWSER_CHROME=relative"}); e == nil {
		t.Fatal("accepted relative override")
	}
	found, e := chromeExecutable([]string{"EV_BROWSER_CHROME=" + binary, "PATH=/nonexistent"})
	if e != nil || found != binary {
		t.Fatalf("override: %q %v", found, e)
	}
	if _, e = chromeExecutable([]string{"EV_BROWSER_CHROME=/nonexistent"}); e == nil {
		t.Fatal("accepted missing override")
	}
	env := []string{"PATH=" + filepath.Dir(binary)}
	found, e = chromeExecutable(env)
	if e != nil || found != binary {
		t.Fatalf("PATH: %q %v", found, e)
	}
	before, e := filepath.Glob(filepath.Join(os.TempDir(), "ev-chrome-*"))
	if e != nil {
		t.Fatal(e)
	}
	if _, e = startChrome(
		"/nonexistent-directory",
		[]string{"EV_BROWSER_CHROME=" + binary},
	); e == nil {
		t.Fatal("expected launch failure")
	}
	after, _ := filepath.Glob(filepath.Join(os.TempDir(), "ev-chrome-*"))
	if len(before) != len(after) {
		t.Fatal("failed start leaked profile")
	}
}

func TestChromeCloseBounded(t *testing.T) {
	path := filepath.Join(t.TempDir(), "chrome")
	if e := os.WriteFile(
		path,
		[]byte("#!/bin/sh\ntrap '' TERM\nwhile :; do :; done\n"),
		0o700,
	); e != nil {
		t.Fatal(e)
	}
	p, e := startChrome(t.TempDir(), []string{"EV_BROWSER_CHROME=" + path})
	if e != nil {
		t.Fatal(e)
	}
	start := time.Now()
	if e = p.close(); e != nil {
		t.Fatal(e)
	}
	if time.Since(start) > time.Second {
		t.Fatal("shutdown blocked")
	}
}

func TestChromeEscapedDescendantDoesNotRetainProfile(t *testing.T) {
	binary := helperChrome(t)
	p, err := startChrome(
		t.TempDir(),
		[]string{"EV_BROWSER_CHROME=" + binary, "EV_CHROME_HELPER=1", "SPAWN_ESCAPED=1"},
	)
	if err != nil {
		t.Fatal(err)
	}
	line, err := bufio.NewReader(p.input).ReadString('\n')
	if err != nil {
		t.Fatal(err)
	}
	pid, err := strconv.Atoi(strings.TrimSpace(line))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = syscall.Kill(pid, syscall.SIGKILL) }()
	// Chrome's crash handler leaves the group and holds stderr like this helper.
	started := time.Now()
	if err = p.close(); err != nil {
		t.Fatal(err)
	}
	if time.Since(started) > 2*time.Second {
		t.Fatal("descendant blocked cleanup")
	}
	if _, err = os.Stat(p.dir); !os.IsNotExist(err) {
		t.Fatalf("profile retained: %v", err)
	}
}

func TestChromeSweepsProfilesOfDeadOwners(t *testing.T) {
	t.Setenv("TMPDIR", t.TempDir())
	dead := filepath.Join(os.TempDir(), profilePrefix+"dead")
	starting := filepath.Join(os.TempDir(), profilePrefix+"starting")
	other := filepath.Join(os.TempDir(), "other")
	for _, dir := range []string{dead, starting, other} {
		if err := os.Mkdir(dir, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(dead, profileLock), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	live, err := os.MkdirTemp("", profilePrefix)
	if err != nil {
		t.Fatal(err)
	}
	lock, err := lockProfile(live)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = lock.Close() }()
	sweepProfiles()
	for dir, kept := range map[string]bool{dead: false, starting: true, other: true, live: true} {
		if _, err := os.Stat(dir); (err == nil) != kept {
			t.Errorf("%s: kept=%v want %v", dir, err == nil, kept)
		}
	}
}

func TestChromeExitedGroupProbe(t *testing.T) {
	p, err := startChrome(
		t.TempDir(),
		[]string{"EV_BROWSER_CHROME=" + helperChrome(t), "EV_CHROME_HELPER=1"},
	)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = os.RemoveAll(p.dir) }()
	// stderr EOF establishes that the helper has closed its descriptors before signaling.
	_ = p.input.Close()
	_ = p.output.Close()
	select {
	case <-p.stderrDone:
	case <-time.After(3 * time.Second):
		t.Fatal("helper did not exit")
	}
	time.Sleep(50 * time.Millisecond)
	pgid := p.cmd.Process.Pid
	killErr := syscall.Kill(-pgid, syscall.SIGKILL)
	waitErr := p.cmd.Wait()
	probeErr := syscall.Kill(-pgid, 0)
	t.Logf("unreaped group kill: %v; wait: %v; reaped group probe: %v", killErr, waitErr, probeErr)
	if waitErr != nil || probeErr != syscall.ESRCH {
		t.Fatalf("helper cleanup unconfirmed: wait=%v probe=%v", waitErr, probeErr)
	}
}

func TestChromeGroupStopError(t *testing.T) {
	for _, tt := range []struct {
		name      string
		killErr   error
		reaped    bool
		probeErr  error
		wantErr   error
		wantProbe bool
	}{
		{name: "signaled"},
		{name: "already absent", killErr: syscall.ESRCH},
		{name: "reaped zombie group", killErr: syscall.EPERM, reaped: true, probeErr: syscall.ESRCH, wantProbe: true},
		{name: "not reaped", killErr: syscall.EPERM, probeErr: syscall.ESRCH, wantErr: syscall.EPERM},
		{name: "live or reused group", killErr: syscall.EPERM, reaped: true, wantErr: syscall.EPERM, wantProbe: true},
		{name: "forbidden group", killErr: syscall.EPERM, reaped: true, probeErr: syscall.EPERM, wantErr: syscall.EPERM, wantProbe: true},
		{name: "other probe failure", killErr: syscall.EPERM, reaped: true, probeErr: syscall.EINVAL, wantErr: syscall.EPERM, wantProbe: true},
		{name: "other signal failure", killErr: syscall.EINVAL, reaped: true, probeErr: syscall.ESRCH, wantErr: syscall.EINVAL},
	} {
		t.Run(tt.name, func(t *testing.T) {
			probed := false
			err := chromeGroupStopError(tt.killErr, tt.reaped, func() error {
				probed = true
				return tt.probeErr
			})
			if err != tt.wantErr || probed != tt.wantProbe {
				t.Fatalf(
					"error=%v probed=%v; want error=%v probed=%v",
					err,
					probed,
					tt.wantErr,
					tt.wantProbe,
				)
			}
		})
	}
}

func TestChromeIgnoresRelativePathEntries(t *testing.T) {
	workspace := t.TempDir()
	if err := os.MkdirAll(filepath.Join(workspace, "bin"), 0o700); err != nil {
		t.Fatal(err)
	}
	planted := filepath.Join(workspace, "bin", "chromium")
	if err := os.WriteFile(planted, []byte("#!/bin/sh\n"), 0o700); err != nil {
		t.Fatal(err)
	}
	t.Chdir(workspace)
	found, err := chromeExecutable([]string{"PATH=bin:.:"})
	if err == nil && strings.HasPrefix(found, workspace) {
		t.Fatalf("ran a workspace file as Chrome: %s", found)
	}
}
