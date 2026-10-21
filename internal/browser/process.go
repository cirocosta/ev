package browser

import (
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	stdruntime "runtime"
	"strings"
	"sync"
	"syscall"
	"time"
)

type chromeProcess struct {
	input, output *os.File
	dir           string
	lock          *os.File
	cmd           *exec.Cmd
	stderr        chromeDiagnostic
	stderrRead    *os.File
	stderrDone    chan struct{}
	once          sync.Once
	done          chan struct{}
	closeErr      error
}
type chromeDiagnostic struct {
	mu   sync.Mutex
	text []byte
}

func (d *chromeDiagnostic) Write(p []byte) (int, error) {
	d.mu.Lock()
	defer d.mu.Unlock()
	n := len(p)
	if len(p) > 4096 {
		p = p[len(p)-4096:]
	}
	d.text = append(d.text, p...)
	if len(d.text) > 4096 {
		d.text = d.text[len(d.text)-4096:]
	}
	return n, nil
}

func (p *chromeProcess) diagnostic() string {
	p.stderr.mu.Lock()
	defer p.stderr.mu.Unlock()
	return string(p.stderr.text)
}

func chromeEnvValue(env []string, key string) string {
	result := ""
	for _, entry := range env {
		if value, ok := strings.CutPrefix(entry, key+"="); ok {
			result = value
		}
	}
	return result
}

func chromeExecutable(env []string) (string, error) {
	if override := chromeEnvValue(env, "EV_BROWSER_CHROME"); override != "" {
		if !filepath.IsAbs(override) {
			return "", errors.New("EV_BROWSER_CHROME must be an absolute executable path")
		}
		if !chromeExecutableFile(override) {
			return "", fmt.Errorf("EV_BROWSER_CHROME is not an executable file: %s", override)
		}
		return override, nil
	}
	return chromePathExecutable(env)
}

func chromePathExecutable(env []string) (string, error) {
	for _, base := range filepath.SplitList(chromeEnvValue(env, "PATH")) {
		// like exec.LookPath, never run a workspace file found through a relative entry.
		if !filepath.IsAbs(base) {
			continue
		}
		for _, name := range []string{"google-chrome", "chromium", "chromium-browser", "chrome"} {
			candidate := filepath.Join(base, name)
			if chromeExecutableFile(candidate) {
				return candidate, nil
			}
		}
	}
	return chromeAppExecutable()
}

func chromeAppExecutable() (string, error) {
	if stdruntime.GOOS == "darwin" {
		for _, path := range []string{"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Chromium.app/Contents/MacOS/Chromium"} {
			if chromeExecutableFile(path) {
				return path, nil
			}
		}
	}
	return "", errors.New(
		"install Chrome or Chromium on the session PATH, or set EV_BROWSER_CHROME to an absolute executable path",
	)
}

func chromeExecutableFile(path string) bool {
	info, err := os.Stat(path)
	return err == nil && info.Mode().IsRegular() && info.Mode()&0o111 != 0
}

func startChrome(dir string, env []string) (*chromeProcess, error) {
	if env == nil {
		env = os.Environ()
	}
	binary, err := chromeExecutable(env)
	if err != nil {
		return nil, err
	}
	sweepProfiles()
	profile, err := os.MkdirTemp("", profilePrefix)
	if err != nil {
		return nil, err
	}
	p := &chromeProcess{dir: profile, done: make(chan struct{})}
	if p.lock, err = lockProfile(profile); err == nil {
		err = p.launch(binary, dir, env)
	}
	if err != nil {
		_ = os.RemoveAll(profile)
		if p.lock != nil {
			_ = p.lock.Close()
		}
		return nil, err
	}
	return p, nil
}

const (
	profilePrefix = "ev-chrome-"
	profileLock   = ".ev-owner"
)

// lockProfile marks a profile as owned for as long as this process lives.
// the kernel drops the lock when ev dies, even by SIGKILL.
func lockProfile(dir string) (*os.File, error) {
	f, err := os.OpenFile(filepath.Join(dir, profileLock), os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return nil, err
	}
	if err = syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		_ = f.Close()
		return nil, err
	}
	return f, nil
}

// sweepProfiles removes profiles left by an ev that died before cleanup.
// a profile without an owner file may still be starting, so it stays.
func sweepProfiles() {
	dirs, _ := filepath.Glob(filepath.Join(os.TempDir(), profilePrefix+"*"))
	for _, dir := range dirs {
		f, err := os.Open(filepath.Join(dir, profileLock))
		if err != nil {
			continue
		}
		if syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB) == nil {
			_ = os.RemoveAll(dir)
		}
		_ = f.Close()
	}
}

func (p *chromeProcess) launch(binary, dir string, env []string) error {
	childRead, output, err := os.Pipe()
	if err != nil {
		return err
	}
	input, childWrite, err := os.Pipe()
	if err != nil {
		_ = childRead.Close()
		_ = output.Close()
		return err
	}
	p.input, p.output = input, output
	defer func() { _ = childRead.Close() }()
	defer func() { _ = childWrite.Close() }()
	args := []string{
		"--headless=new",
		"--remote-debugging-pipe",
		"--user-data-dir=" + p.dir,
		"--no-first-run",
		"--no-default-browser-check",
		"--disable-background-networking",
		"--disable-component-update",
		"--disable-sync",
		"--disable-extensions",
		"--mute-audio",
	}
	// disposable profiles must not read or write the user's keychain or keyring.
	switch stdruntime.GOOS {
	case "darwin":
		args = append(args, "--use-mock-keychain")
	case "linux":
		args = append(args, "--password-store=basic")
	}
	p.cmd = exec.Command(binary, append(args, "about:blank")...)
	p.cmd.Dir = dir
	p.cmd.Env = append([]string{}, env...)
	p.cmd.ExtraFiles = []*os.File{childRead, childWrite}
	p.cmd.SysProcAttr = chromeProcessAttributes()
	if err = p.startWithDiagnostics(); err != nil {
		_ = input.Close()
		_ = output.Close()
	}
	return err
}

func (p *chromeProcess) startWithDiagnostics() error {
	read, write, err := os.Pipe()
	if err != nil {
		return err
	}
	defer func() { _ = write.Close() }()
	p.cmd.Stderr = write
	if err = p.cmd.Start(); err != nil {
		_ = read.Close()
		return err
	}
	p.stderrRead = read
	p.stderrDone = make(chan struct{})
	go func() { _, _ = io.Copy(&p.stderr, read); _ = read.Close(); close(p.stderrDone) }()
	return nil
}

func (p *chromeProcess) close() error {
	p.once.Do(func() { go p.shutdown() })
	select {
	case <-p.done:
		return p.closeErr
	case <-time.After(3 * time.Second):
		return fmt.Errorf("chrome cleanup unconfirmed; profile retained at %s", p.dir)
	}
}

func (p *chromeProcess) shutdown() {
	defer close(p.done)
	_ = p.input.Close()
	_ = p.output.Close()
	// pipe EOF lets Chrome begin exiting before the group is killed.
	time.Sleep(50 * time.Millisecond)
	// do not reap the group leader until signaling: its unreaped PID anchors ownership.
	pgid := p.cmd.Process.Pid
	killErr := syscall.Kill(-pgid, syscall.SIGKILL)
	waitErr := p.cmd.Wait()
	killErr = chromeGroupStopError(killErr, p.cmd.ProcessState != nil, func() error {
		// after reaping, the ID can be reused: only probe, never signal it.
		return syscall.Kill(-pgid, 0)
	})
	if killErr != nil {
		p.closeErr = fmt.Errorf("stop Chrome group; profile retained at %s: %w", p.dir, killErr)
		return
	}
	if waitErr != nil && p.cmd.ProcessState == nil {
		p.closeErr = fmt.Errorf("reap Chrome; profile retained at %s: %w", p.dir, waitErr)
		return
	}
	// Chrome's crash handler leaves the group by design and keeps stderr open
	// until it notices the browser is gone. it never writes into the profile.
	select {
	case <-p.stderrDone:
	case <-time.After(time.Second):
		_ = p.stderrRead.Close()
	}
	if err := os.RemoveAll(p.dir); err != nil {
		p.closeErr = fmt.Errorf("remove Chrome profile %s: %w", p.dir, err)
	}
	// a profile that may still be in use keeps its lock; this one is done.
	_ = p.lock.Close()
}

func chromeGroupStopError(killErr error, reaped bool, probe func() error) error {
	if killErr == nil || errors.Is(killErr, syscall.ESRCH) {
		return nil
	}
	// darwin can deny a signal to a group containing only the zombie leader.
	// accept that denial only after reaping and confirming the group is gone.
	if errors.Is(killErr, syscall.EPERM) && reaped && errors.Is(probe(), syscall.ESRCH) {
		return nil
	}
	return killErr
}
