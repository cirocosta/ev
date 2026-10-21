package browser

import (
	"bufio"
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"time"
)

func envValue(env []string, key string) string {
	value := ""
	for _, v := range env {
		if strings.HasPrefix(v, key+"=") {
			value = strings.TrimPrefix(v, key+"=")
		}
	}
	return value
}

func browserBinary(dir string, env []string) (string, error) {
	path := envValue(env, "EV_BROWSER_BIN")
	if path != "" && !filepath.IsAbs(path) {
		return "", errors.New("EV_BROWSER_BIN must be an absolute native executable path")
	}
	if path == "" {
		path = lookupBrowser(dir, env)
	}
	if path == "" {
		return "", errors.New(
			"install native agent-browser 0.39.1 on the session PATH or set EV_BROWSER_BIN",
		)
	}
	return path, validateNative(path)
}

func validateNative(path string) error {
	fd, err := syscall.Open(path, syscall.O_RDONLY|syscall.O_NONBLOCK, 0)
	if err != nil {
		return err
	}
	file := os.NewFile(uintptr(fd), path)
	info, err := file.Stat()
	if err == nil && (!info.Mode().IsRegular() || info.Mode()&0o111 == 0) {
		err = errors.New("browser executable must be a regular executable file")
	}
	defer func() { _ = file.Close() }()
	if err != nil {
		return err
	}
	var magic [4]byte
	if _, err = file.Read(magic[:]); err != nil {
		return err
	}
	n := binary.BigEndian.Uint32(magic[:])
	if string(magic[:]) != "\x7fELF" && n != 0xfeedfacf && n != 0xcffaedfe && n != 0xcafebabe &&
		n != 0xbebafeca {
		return errors.New("browser executable must be native, not a Node or script launcher")
	}
	return nil
}

func runtimeEnv(env []string, dir string) []string {
	result := make([]string, 0, len(env)+8)
	for _, v := range env {
		if !strings.HasPrefix(v, "AGENT_BROWSER_") {
			result = append(result, v)
		}
	}
	return append(
		result,
		"AGENT_BROWSER_DAEMON=1",
		"AGENT_BROWSER_SESSION=browser",
		"AGENT_BROWSER_SOCKET_DIR="+dir,
		"AGENT_BROWSER_PROFILE="+filepath.Join(dir, "profile"),
		"AGENT_BROWSER_IDLE_TIMEOUT_MS=0",
		"AGENT_BROWSER_DEFAULT_TIMEOUT=10000",
		"AGENT_BROWSER_NO_WEBMCP=1",
	)
}

func startRuntime(ctx context.Context, dir string, env []string) (*runtime, error) {
	path, err := browserBinary(dir, env)
	if err != nil {
		return nil, err
	}
	if err := checkBrowserVersion(ctx, path, dir, env); err != nil {
		return nil, err
	}
	scratch, err := os.MkdirTemp("/tmp", "evb-")
	if err != nil {
		return nil, err
	}
	r := &runtime{dir: scratch, done: make(chan struct{})}
	r.cmd = exec.Command(path)
	r.cmd.Dir = dir
	r.cmd.Env = runtimeEnv(env, scratch)
	r.cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	if err = r.cmd.Start(); err != nil {
		_ = os.RemoveAll(scratch)
		return nil, err
	}
	go func() {
		r.waitErr = r.cmd.Wait()
		r.cleanupMu.Lock()
		r.cleanupErr = errors.Join(r.cleanupErr, r.stopProfiles())
		if r.cleanupErr == nil {
			r.cleanupErr = os.RemoveAll(r.dir)
		}
		r.cleanupMu.Unlock()
		close(r.done)
	}()
	return r.awaitConnection(ctx)
}

func (r *runtime) awaitConnection(ctx context.Context) (*runtime, error) {
	startup, cancelStartup := context.WithTimeout(ctx, 5*time.Second)
	defer cancelStartup()
	for {
		conn, dialErr := (&net.Dialer{}).DialContext(
			startup,
			"unix",
			filepath.Join(r.dir, "browser.sock"),
		)
		if dialErr == nil {
			r.conn = conn
			r.reader = bufio.NewReader(conn)
			if err := startup.Err(); err != nil {
				return r.startupFailed(err)
			}
			return r, nil
		}
		select {
		case <-startup.Done():
			return r.startupFailed(startup.Err())
		case <-r.done:
			return r.startupFailed(errors.New("browser daemon exited before opening its socket"))
		case <-time.After(10 * time.Millisecond):
		}
	}
}

func (r *runtime) startupFailed(err error) (*runtime, error) {
	if cleanup := r.close(); cleanup != nil {
		// preserve the owner so the session cannot launch another generation.
		return r, errors.Join(err, cleanup)
	}
	return nil, err
}

type boundedOutput struct{ data []byte }

func (b *boundedOutput) Write(p []byte) (int, error) {
	if len(b.data)+len(p) > 4096 {
		return 0, errors.New("browser version output too large")
	}
	b.data = append(b.data, p...)
	return len(p), nil
}

func (r *runtime) close() error {
	r.closeOnce.Do(func() {
		if r.conn != nil {
			_ = r.conn.Close()
		}
		r.cleanupMu.Lock()
		select {
		case <-r.done:
		default:
			r.cleanupErr = errors.Join(r.cleanupErr, r.stopDaemon())
		}
		r.cleanupMu.Unlock()
		select {
		case <-r.done:
			r.closeErr = r.cleanupErr
		case <-time.After(5 * time.Second):
			r.closeErr = fmt.Errorf(
				"browser daemon PID %d did not exit; scratch retained at %s",
				r.cmd.Process.Pid,
				r.dir,
			)
		}
	})
	return r.closeErr
}

func (r *runtime) stopDaemon() error {
	rows, err := processRows()
	if err != nil {
		return err
	}
	for _, row := range rows {
		if row.pid == r.cmd.Process.Pid && row.ppid == os.Getpid() {
			return stopRuntimeTree(row.pid)
		}
	}
	return nil
}

type processRow struct {
	pid, ppid, group int
	args             []string
}

func processRows() ([]processRow, error) {
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	output, err := exec.CommandContext(ctx, "/bin/ps", "-axww", "-o", "pid=,ppid=,pgid=,args=").
		Output()
	if err != nil {
		return nil, err
	}
	var rows []processRow
	for _, line := range strings.Split(string(output), "\n") {
		fields := strings.Fields(line)
		if len(fields) < 3 {
			continue
		}
		row, err := parseProcessRow(fields[:3])
		if err != nil {
			return nil, err
		}
		row.args = fields[3:]
		rows = append(rows, row)
	}
	return rows, nil
}

// freeze each discovered descendant before looking for its children. Chrome
// creates a separate process group, so killing only the daemon group leaks it.
func stopRuntimeTree(pid int) (result error) {
	if err := syscall.Kill(-pid, syscall.SIGSTOP); err != nil && !errors.Is(err, syscall.ESRCH) {
		return err
	}
	owned := map[int]bool{pid: true}
	defer func() {
		if result == nil {
			return
		}
		resumeTree(pid, owned)
	}()
	if err := freezeRuntimeTree(pid, owned); err != nil {
		return err
	}

	return killFrozenTree(pid, owned)
}

func freezeRuntimeTree(pid int, owned map[int]bool) error {
	for {
		rows, err := processRows()
		if err != nil {
			return fmt.Errorf("enumerate owned browser descendants (scratch retained): %w", err)
		}
		added, err := freezeDescendants(rows, owned, pid)
		if err != nil {
			return err
		}
		if !added {
			break
		}
	}
	return nil
}

func killFrozenTree(pid int, owned map[int]bool) error {
	for child := range owned {
		if child != pid {
			if err := syscall.Kill(
				child,
				syscall.SIGKILL,
			); err != nil &&
				!errors.Is(err, syscall.ESRCH) {
				return err
			}
		}
	}
	err := syscall.Kill(-pid, syscall.SIGKILL)
	if errors.Is(err, syscall.ESRCH) {
		return nil
	}
	return err
}

func lookupBrowser(dir string, env []string) string {
	for _, base := range filepath.SplitList(envValue(env, "PATH")) {
		if !filepath.IsAbs(base) {
			base = filepath.Join(dir, base)
		}
		candidate := filepath.Join(base, "agent-browser")
		if info, err := os.Stat(
			candidate,
		); err == nil && info.Mode().IsRegular() &&
			info.Mode()&0o111 != 0 {
			return candidate
		}
	}
	return ""
}

func checkBrowserVersion(ctx context.Context, path, dir string, env []string) error {
	versionCtx, cancel := context.WithTimeout(ctx, 3*time.Second)
	defer cancel()
	version := exec.CommandContext(versionCtx, path, "--version")
	version.Dir = dir
	version.Env = nil
	for _, entry := range env {
		if !strings.HasPrefix(entry, "AGENT_BROWSER_") {
			version.Env = append(version.Env, entry)
		}
	}
	version.WaitDelay = time.Second
	// output is bounded even for a mistakenly configured native executable.
	output := &boundedOutput{}
	version.Stdout = output
	version.Stderr = output
	if err := version.Run(); err != nil {
		return fmt.Errorf("check browser version: %w", err)
	}
	if strings.TrimSpace(string(output.data)) != "agent-browser 0.39.1" {
		return errors.New("browser requires exact version agent-browser 0.39.1")
	}
	return nil
}

func freezeDescendants(rows []processRow, owned map[int]bool, group int) (bool, error) {
	includeGroup(rows, owned, group)
	added := false
	for _, row := range rows {
		if owned[row.ppid] && !owned[row.pid] {
			if err := syscall.Kill(
				row.pid,
				syscall.SIGSTOP,
			); err != nil &&
				!errors.Is(err, syscall.ESRCH) {
				return false, err
			}
			owned[row.pid] = true
			added = true
		}
	}
	return added, nil
}

func parseProcessRow(fields []string) (processRow, error) {
	values := make([]int, 3)
	for i, field := range fields {
		value, err := strconv.Atoi(field)
		if err != nil || value < 0 {
			return processRow{}, errors.New("invalid process enumeration; browser scratch retained")
		}
		values[i] = value
	}
	if values[0] < 1 {
		return processRow{}, errors.New("invalid process identity; browser scratch retained")
	}
	return processRow{pid: values[0], ppid: values[1], group: values[2]}, nil
}

// only the private profile argv establishes ownership after reparenting.
func (r *runtime) stopProfiles() error {
	marker := "--user-data-dir=" + filepath.Join(r.dir, "profile")
	rows, err := processRows()
	if err != nil {
		return fmt.Errorf("enumerate browser processes; scratch retained at %s: %w", r.dir, err)
	}
	groups := map[int]bool{}
	ownGroup := syscall.Getpgrp()
	for _, row := range rows {
		if slices.Contains(row.args, marker) && row.group != ownGroup && row.group > 1 {
			groups[row.group] = true
		}
	}
	if err := freezeProfileGroups(marker, groups); err != nil {
		return err
	}

	for group := range groups {
		if err := stopRuntimeTree(group); err != nil {
			resumeGroups(groups)
			return err
		}
	}
	return nil
}

func profileGroupExists(marker string, group int) (bool, error) {
	rows, err := processRows()
	if err != nil {
		return false, err
	}
	for _, row := range rows {
		if row.group == group && slices.Contains(row.args, marker) {
			return true, nil
		}
	}
	return false, nil
}

func freezeProfileGroups(marker string, groups map[int]bool) (result error) {
	// freeze every matching group before walking any tree. A fresh scan
	// confirms the private marker and group immediately before each signal.
	defer func() {
		if result != nil {
			resumeGroups(groups)
		}
	}()
	for group := range groups {
		verified, err := profileGroupExists(marker, group)
		if err != nil {
			return err
		}
		if !verified {
			delete(groups, group)
			continue
		}
		if err := syscall.Kill(
			-group,
			syscall.SIGSTOP,
		); err != nil &&
			!errors.Is(err, syscall.ESRCH) {
			return err
		}
	}
	return nil
}

func resumeGroups(groups map[int]bool) {
	for group := range groups {
		_ = syscall.Kill(-group, syscall.SIGCONT)
	}
}

func resumeTree(pid int, owned map[int]bool) {
	for child := range owned {
		_ = syscall.Kill(child, syscall.SIGCONT)
	}
	_ = syscall.Kill(-pid, syscall.SIGCONT)
}

func includeGroup(rows []processRow, owned map[int]bool, group int) {
	for _, row := range rows {
		if row.group == group {
			owned[row.pid] = true
		}
	}
}
