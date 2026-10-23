package server

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"syscall"
	"time"
	"unicode"
)

// SSHWorker describes an existing remote ev Unix listener, not a deployment.
type SSHWorker struct {
	Name   string `json:"name"`
	Host   string `json:"host"`
	Config string `json:"config,omitempty"`
	Socket string `json:"socket"`
}

// UnmarshalJSON rejects null strings consistently with the Settings editor.
func (w *SSHWorker) UnmarshalJSON(data []byte) error {
	type plain SSHWorker
	var value plain
	if err := json.Unmarshal(data, &value); err != nil {
		return err
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(data, &fields); err != nil {
		return err
	}
	for _, key := range []string{"name", "host", "config", "socket"} {
		if bytes.Equal(bytes.TrimSpace(fields[key]), []byte("null")) {
			return fmt.Errorf("SSH worker %s must be a string, not null", key)
		}
	}
	*w = SSHWorker(value)
	return nil
}

var (
	sshAlias = regexp.MustCompile(`^[a-zA-Z0-9_][a-zA-Z0-9_.@-]{0,127}$`)
	sshName  = regexp.MustCompile(`^[a-z0-9][a-z0-9_-]{0,63}$`)
)

func readSSHWorkers(path string) ([]SSHWorker, error) {
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var root map[string]json.RawMessage
	if err := json.Unmarshal(data, &root); err != nil {
		return nil, err
	}
	if root == nil {
		return nil, errors.New("settings must be a JSON object")
	}
	raw, ok := root["ssh_workers"]
	if !ok {
		return nil, nil
	}
	if bytes.Equal(bytes.TrimSpace(raw), []byte("null")) {
		return nil, errors.New("ssh_workers must be an array, not null")
	}
	var workers []SSHWorker
	if err := json.Unmarshal(raw, &workers); err != nil {
		return nil, err
	}
	return workers, validateSSHWorkers(workers)
}

func validateSSHWorkers(workers []SSHWorker) error {
	if len(workers) > 32 {
		return errors.New("configure at most 32 SSH workers")
	}
	seen := map[string]bool{}
	for _, w := range workers {
		if !sshName.MatchString(w.Name) || w.Name == "local" || seen[w.Name] {
			return fmt.Errorf(
				"invalid or duplicate SSH worker name %.64q; use lowercase letters, digits, underscores or hyphens",
				w.Name,
			)
		}
		seen[w.Name] = true
		if err := validateSSHWorker(w); err != nil {
			return err
		}
	}
	return nil
}

func validateSSHWorker(w SSHWorker) error {
	if !sshAlias.MatchString(w.Host) {
		return fmt.Errorf("invalid SSH alias for %s", w.Name)
	}
	if strings.Contains(w.Socket, `\`) {
		return fmt.Errorf(
			"%s socket: use a path without backslashes (OpenSSH forwarding syntax)",
			w.Name,
		)
	}
	if err := sshPath(w.Socket, false); err != nil {
		return fmt.Errorf("%s socket: %w", w.Name, err)
	}
	if err := sshPath(w.Config, true); err != nil {
		return fmt.Errorf("%s config: %w", w.Name, err)
	}
	return nil
}

func sshPath(path string, optional bool) error {
	if optional && path == "" {
		return nil
	}
	if !filepath.IsAbs(path) || len(path) > 1024 || strings.ContainsAny(path, ":%$\n\r\x00") {
		return errors.New(
			"use an absolute literal path without colons, percent signs, dollar signs or control characters",
		)
	}
	for _, c := range path {
		if unicode.IsControl(c) {
			return errors.New("path contains control characters")
		}
	}
	return nil
}

type sshWorkers struct {
	mu       sync.Mutex
	machines map[string]Machine
	report   func(error)
}

func (s *sshWorkers) snapshot() []Machine {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make([]Machine, 0, len(s.machines))
	for _, m := range s.machines {
		out = append(out, m)
	}
	slices.SortFunc(out, func(a, b Machine) int { return strings.Compare(a.Name, b.Name) })
	return out
}
func (s *sshWorkers) publish(m Machine) { s.mu.Lock(); defer s.mu.Unlock(); s.machines[m.Name] = m }

type sshJob struct {
	config SSHWorker
	cancel context.CancelFunc
	done   chan struct{}
}

func stopSSHJobs(jobs map[string]*sshJob) {
	for _, j := range jobs {
		j.cancel()
	}
	for _, j := range jobs {
		<-j.done
	}
}

func (s *sshWorkers) run(ctx context.Context, path string) {
	jobs := make(map[string]*sshJob)
	defer stopSSHJobs(jobs)
	tick := time.NewTicker(time.Second)
	defer tick.Stop()
	lastError := ""
	for {
		next, err := readSSHWorkers(path)
		if err == nil {
			s.reconcile(ctx, next, jobs)
			lastError = ""
		} else if err.Error() != lastError {
			if s.report != nil {
				s.report(fmt.Errorf("SSH workers: fix %s: %w", path, err))
			}
			lastError = err.Error()
		}
		select {
		case <-ctx.Done():
			return
		case <-tick.C:
		}
	}
}

func (s *sshWorkers) reconcile(ctx context.Context, next []SSHWorker, jobs map[string]*sshJob) {
	desired := make(map[string]SSHWorker, len(next))
	for _, w := range next {
		desired[w.Name] = w
	}
	for name, j := range jobs {
		if desired[name] == j.config {
			continue
		}
		j.cancel()
		<-j.done
		delete(jobs, name)
		s.mu.Lock()
		delete(s.machines, "ssh:"+name)
		s.mu.Unlock()
	}
	for _, w := range next {
		if jobs[w.Name] != nil {
			continue
		}
		jobs[w.Name] = s.startWorker(ctx, w)
	}
}

func (s *sshWorkers) startWorker(ctx context.Context, w SSHWorker) *sshJob {
	child, cancel := context.WithCancel(ctx)
	j := &sshJob{config: w, cancel: cancel, done: make(chan struct{})}
	s.publish(Machine{Name: "ssh:" + w.Name, Diagnostic: "connecting"})
	go func() { defer close(j.done); s.worker(child, w) }()
	return j
}

func (s *sshWorkers) worker(ctx context.Context, w SSHWorker) {
	// retained clients capture this path, so only worker removal may discard it.
	var dir string
	defer func() {
		if dir != "" {
			_ = os.RemoveAll(dir)
		}
	}()
	delay := time.Second
	for ctx.Err() == nil {
		err := s.tunnel(ctx, w, &dir)
		if ctx.Err() != nil {
			return
		}
		s.workerFailure(w, err)
		select {
		case <-ctx.Done():
			return
		case <-time.After(delay):
		}
		delay = min(delay*2, 30*time.Second)
	}
}

func (s *sshWorkers) workerFailure(w SSHWorker, err error) {
	s.publish(Machine{
		Name:       "ssh:" + w.Name,
		Diagnostic: "check SSH authentication, host key and remote ev socket",
	})
	if s.report != nil {
		s.report(fmt.Errorf("SSH worker %s: %w", w.Name, err))
	}
}

// limitedCapture drains output without retaining unbounded child diagnostics.
type limitedCapture struct {
	bytes.Buffer
	limit int
}

func (b *limitedCapture) Write(p []byte) (int, error) {
	n := len(p)
	if b.Len() < b.limit {
		_, _ = b.Buffer.Write(p[:min(len(p), b.limit-b.Len())])
	}
	return n, nil
}

func sshCommand(ctx context.Context, args ...string) *exec.Cmd {
	cmd := exec.CommandContext(ctx, "ssh", args...)
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Cancel = func() error { return syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
	cmd.WaitDelay = time.Second
	return cmd
}

// masterArgs starts an isolated master: clearing forwards here does not remove
// the later explicit control-protocol forward, and preserves the user's config.
func masterArgs(w SSHWorker, control string) []string {
	args := []string{"-n", "-N", "-T", "-M", "-S", control}
	if w.Config != "" {
		args = append(args, "-F", w.Config)
	}
	for _, option := range []string{
		"BatchMode=yes", "StrictHostKeyChecking=yes", "ExitOnForwardFailure=yes",
		"ConnectTimeout=10", "ConnectionAttempts=1", "Tunnel=no",
		"ServerAliveInterval=15", "ServerAliveCountMax=2", "ForwardAgent=no",
		"ForwardX11=no", "ControlMaster=yes", "ControlPersist=no",
		"ClearAllForwardings=yes", "PermitLocalCommand=no", "StreamLocalBindMask=0177",
		"StreamLocalBindUnlink=no", "ForkAfterAuthentication=no",
		"RemoteCommand=none", "RequestTTY=no",
	} {
		args = append(args, "-o", option)
	}
	return append(args, w.Host)
}

func forwardArgs(control, path string, w SSHWorker) []string {
	return []string{
		"-F", "/dev/null", "-S", control, "-O", "forward",
		"-o", "ClearAllForwardings=no", "-o", "ExitOnForwardFailure=yes",
		"-L", path + ":" + w.Socket, w.Host,
	}
}

func forwardSSH(ctx context.Context, control, path string, w SSHWorker) bool {
	if !privateSSHSocket(control) {
		return false
	}
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	cmd := sshCommand(ctx, forwardArgs(control, path, w)...)
	cmd.Stderr = &limitedCapture{limit: 4096}
	return cmd.Run() == nil || privateSSHSocket(path)
}

func (s *sshWorkers) tunnel(ctx context.Context, w SSHWorker, dir *string) error {
	if *dir == "" {
		var err error
		*dir, err = os.MkdirTemp("/tmp", "ev-ssh-")
		if err != nil {
			return err
		}
	}
	path := filepath.Join(*dir, "s")
	control := filepath.Join(*dir, "c")
	// the old process group has exited before retry; remove only our entries.
	for _, socket := range []string{path, control} {
		if err := os.Remove(socket); err != nil && !errors.Is(err, os.ErrNotExist) {
			return fmt.Errorf("remove stale SSH socket: %w", err)
		}
	}
	child, cancel := context.WithCancel(ctx)
	defer cancel()
	cmd := sshCommand(child, masterArgs(w, control)...)
	stderr := &limitedCapture{limit: 4096}
	cmd.Stderr = stderr
	if err := cmd.Start(); err != nil {
		return err
	}
	done := make(chan sshExit, 1)
	go func() { done <- sshExit{cmd.Wait()} }()
	transport := &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			var d net.Dialer
			return d.DialContext(ctx, "unix", path)
		},
	}
	defer transport.CloseIdleConnections()
	client := &http.Client{
		Transport:     transport,
		Timeout:       probeTimeout,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
	return s.watchTunnel(ctx, w, path, control, cmd, done, client, cancel)
}

type sshExit struct{ err error }

func (s *sshWorkers) watchTunnel(
	ctx context.Context,
	w SSHWorker,
	path, control string,
	cmd *exec.Cmd,
	done <-chan sshExit,
	client *http.Client,
	cancel context.CancelFunc,
) error {
	forwarded := false
	tick := time.NewTicker(300 * time.Millisecond)
	defer tick.Stop()
	for {
		select {
		case <-ctx.Done():
			cancel()
			<-done
			return ctx.Err()
		case err := <-done:
			// descendants may still own inherited descriptors after ssh exits.
			_ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL)
			return fmt.Errorf("SSH exited (%v); verify the alias with ssh outside Ev", err.err)
		case <-tick.C:
			if !forwarded {
				forwarded = forwardSSH(ctx, control, path, w)
			}
			s.publish(probeSSHMachine(ctx, client, w, path))
		}
	}
}

func probeSSHMachine(ctx context.Context, client *http.Client, w SSHWorker, path string) Machine {
	m := Machine{
		Name:       "ssh:" + w.Name,
		Diagnostic: "waiting for compatible remote ev; check its socket and version",
	}
	info := sshProbe(ctx, client, path)
	if info == nil {
		return m
	}
	m.Online = true
	m.Unix = path
	m.Host = info.Host
	m.Build = info.Build
	m.Diagnostic = ""
	if info.Host != nil {
		m.OS = info.Host.OS
	}
	return m
}

func sshProbe(ctx context.Context, client *http.Client, path string) *Info {
	if !privateSSHSocket(path) {
		return nil
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, "http://ev/v1/info", nil)
	if err != nil {
		return nil
	}
	response, err := client.Do(req)
	if err != nil {
		return nil
	}
	defer func() { _ = response.Body.Close() }()
	var info Info
	if response.StatusCode != http.StatusOK ||
		json.NewDecoder(io.LimitReader(response.Body, 1<<20)).Decode(&info) != nil ||
		info.API != API {
		return nil
	}
	return &info
}

func privateSSHSocket(path string) bool {
	stat, err := os.Lstat(path)
	if err != nil || stat.Mode()&os.ModeSocket == 0 || stat.Mode().Perm() != 0o600 {
		return false
	}
	owner, ok := stat.Sys().(*syscall.Stat_t)
	return ok && owner.Uid == uint32(os.Getuid())
}
