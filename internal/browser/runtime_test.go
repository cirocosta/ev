package browser

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"net"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestMain(m *testing.M) {
	if os.Getenv("EV_RUNTIME_PROFILE_CHILD") == "1" {
		for {
			time.Sleep(time.Hour)
		}
	}

	if os.Getenv("EV_RUNTIME_HELPER") == "1" {
		if len(os.Args) > 1 && os.Args[1] == "--version" {
			switch os.Getenv("EV_RUNTIME_VERSION") {
			case "fail":
				os.Exit(7)
			case "wrong":
				println("agent-browser 0.0.0")
			case "stall":
				time.Sleep(10 * time.Second)
			default:
				println("agent-browser 0.39.1")
			}
			os.Exit(0)
		}
		signal.Ignore(syscall.SIGTERM)
		if marker := os.Getenv("EV_RUNTIME_STARTUP_STALL"); marker != "" {
			child := exec.Command("/bin/sleep", "60")
			child.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
			if err := child.Start(); err != nil {
				os.Exit(4)
			}
			data, _ := json.Marshal(
				map[string]any{
					"pid": child.Process.Pid,
					"dir": os.Getenv("AGENT_BROWSER_SOCKET_DIR"),
				},
			)
			_ = os.WriteFile(marker, data, 0o600)
			for {
				time.Sleep(time.Hour)
			}
		}
		listener, err := net.Listen(
			"unix",
			filepath.Join(os.Getenv("AGENT_BROWSER_SOCKET_DIR"), "browser.sock"),
		)
		if err != nil {
			os.Exit(2)
		}
		for {
			conn, err := listener.Accept()
			if err != nil {
				os.Exit(3)
			}
			go helperConnection(conn)
		}
	}
	os.Exit(m.Run())
}

func helperConnection(conn net.Conn) {
	defer func() { _ = conn.Close() }()
	scanner := bufio.NewScanner(conn)
	for scanner.Scan() {
		var command map[string]any
		_ = json.Unmarshal(scanner.Bytes(), &command)
		switch command["action"] {
		case "profilechild":
			binary, _ := os.Executable()
			child := exec.Command(binary, "--user-data-dir="+os.Getenv("AGENT_BROWSER_PROFILE"))
			child.Env = append(os.Environ(), "EV_RUNTIME_PROFILE_CHILD=1")
			child.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
			if err := child.Start(); err != nil {
				return
			}
			_ = json.NewEncoder(conn).
				Encode(map[string]any{"id": command["id"], "success": true, "data": child.Process.Pid})
		case "stall":
			child := exec.Command("/bin/sleep", "60")
			child.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
			_ = child.Start()
			_ = os.WriteFile(
				filepath.Join(os.Getenv("AGENT_BROWSER_SOCKET_DIR"), "child"),
				[]byte(strings.TrimSpace(jsonNumber(child.Process.Pid))),
				0o600,
			)
			select {}
		case "disconnect":
			file, _ := os.OpenFile(
				filepath.Join(os.Getenv("AGENT_BROWSER_SOCKET_DIR"), "sent"),
				os.O_CREATE|os.O_APPEND|os.O_WRONLY,
				0o600,
			)
			_, _ = file.WriteString("sent\n")
			_ = file.Close()
			return
		case "malformed":
			_, _ = conn.Write([]byte("{broken}\n"))
		case "missing":
			_ = json.NewEncoder(conn).Encode(map[string]any{"id": command["id"]})
		case "badid":
			_ = json.NewEncoder(conn).Encode(map[string]any{"id": "wrong", "success": true})
		case "oversize":
			_, _ = conn.Write([]byte(strings.Repeat("x", maxFrame+1) + "\n"))
		case "fail":
			_ = json.NewEncoder(conn).
				Encode(map[string]any{"id": command["id"], "success": false, "error": "selector missing"})
		default:
			_ = json.NewEncoder(conn).
				Encode(map[string]any{"id": command["id"], "success": true, "data": map[string]any{"ok": true, "profile": os.Getenv("AGENT_BROWSER_PROFILE"), "cdp": os.Getenv("AGENT_BROWSER_CDP")}})
		}
	}
}
func jsonNumber(n int) string { data, _ := json.Marshal(n); return string(data) }

func helperRuntime(t *testing.T) *runtime {
	t.Helper()
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	env := append(
		os.Environ(),
		"EV_RUNTIME_HELPER=1",
		"EV_BROWSER_BIN="+binary,
		"AGENT_BROWSER_CDP=hostile",
		"AGENT_BROWSER_PROFILE=hostile",
	)
	r, err := startRuntime(t.Context(), t.TempDir(), env)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := r.close(); err != nil {
			t.Error(err)
		}
	})
	return r
}

func TestRuntimePersistentAndBackendFailure(t *testing.T) {
	r := helperRuntime(t)
	for range 3 {
		data, err := r.request(t.Context(), map[string]any{"action": "ok"})
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(string(data), "hostile") {
			t.Fatalf("inherited config: %s", data)
		}
	}
	_, err := r.request(t.Context(), map[string]any{"action": "fail"})
	var transport transportError
	if err == nil || errors.As(err, &transport) {
		t.Fatalf("backend error: %v", err)
	}
	if _, err = r.request(t.Context(), map[string]any{"action": "ok"}); err != nil {
		t.Fatal(err)
	}
}

func TestRuntimeInvalidResponses(t *testing.T) {
	for _, action := range []string{"badid", "oversize", "malformed", "missing"} {
		t.Run(action, func(t *testing.T) {
			r := helperRuntime(t)
			_, err := r.request(t.Context(), map[string]any{"action": action})
			var transport transportError
			if !errors.As(err, &transport) {
				t.Fatalf("expected transport failure: %v", err)
			}
		})
	}
}

func TestRuntimeCancellationAndStalledChildCleanup(t *testing.T) {
	r := helperRuntime(t)
	ctx, cancel := context.WithTimeout(t.Context(), 100*time.Millisecond)
	defer cancel()
	_, err := r.request(ctx, map[string]any{"action": "stall"})
	if err == nil {
		t.Fatal("expected timeout")
	}
	data, err := os.ReadFile(filepath.Join(r.dir, "child"))
	if err != nil {
		t.Fatal(err)
	}
	var pid int
	_ = json.Unmarshal(data, &pid)
	if err := r.close(); err != nil {
		t.Fatal(err)
	}
	if err := r.close(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(r.dir); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("scratch remains: %v", err)
	}
	deadline := time.Now().Add(time.Second)
	for syscall.Kill(pid, 0) == nil && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	// a killed child can briefly remain a zombie until launchd reaps it.
	rows, err := exec.Command("/bin/ps", "-o", "stat=", "-p", jsonNumber(pid)).Output()
	if err == nil && !strings.Contains(string(rows), "Z") {
		t.Fatalf("child still alive: %d %s", pid, rows)
	}
}

func TestRuntimeRejectScriptAndRelativeOverride(t *testing.T) {
	script := filepath.Join(t.TempDir(), "agent-browser")
	if err := os.WriteFile(
		script,
		[]byte("#!/bin/sh\necho agent-browser 0.39.1\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	for _, env := range [][]string{{"EV_BROWSER_BIN=" + script}, {"EV_BROWSER_BIN=relative"}, {"PATH=" + filepath.Dir(script)}} {
		if _, err := startRuntime(t.Context(), t.TempDir(), env); err == nil {
			t.Fatal("accepted non-native binary")
		}
	}
}

func TestRuntimeRealSmoke(t *testing.T) {
	binary := os.Getenv("EV_BROWSER_TEST_BIN")
	if binary == "" {
		t.Skip("set EV_BROWSER_TEST_BIN to pinned native binary")
	}
	r, err := startRuntime(t.Context(), t.TempDir(), append(os.Environ(), "EV_BROWSER_BIN="+binary))
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := r.close(); err != nil {
			t.Error(err)
		}
	}()
	data, err := r.request(t.Context(), map[string]any{"action": "navigate", "url": "about:blank"})
	if err != nil {
		t.Fatal(err)
	}
	t.Log(string(data))
}

func TestRuntimeRealStalledBrowserCleanup(t *testing.T) {
	binary := os.Getenv("EV_BROWSER_TEST_BIN")
	if binary == "" {
		t.Skip("set EV_BROWSER_TEST_BIN to pinned native binary")
	}
	r, err := startRuntime(t.Context(), t.TempDir(), append(os.Environ(), "EV_BROWSER_BIN="+binary))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := r.close(); err != nil {
			t.Error(err)
		}
	})
	if _, err := r.request(
		t.Context(),
		map[string]any{"action": "navigate", "url": "about:blank"},
	); err != nil {
		t.Fatal(err)
	}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = listener.Close() }()
	accepted := make(chan net.Conn, 1)
	go func() {
		conn, err := listener.Accept()
		if err == nil {
			accepted <- conn
		}
	}()
	ctx, cancel := context.WithTimeout(t.Context(), 300*time.Millisecond)
	defer cancel()
	_, err = r.request(
		ctx,
		map[string]any{
			"action":  "navigate",
			"url":     "http://" + listener.Addr().String(),
			"timeout": 60000,
		},
	)
	if err == nil {
		t.Fatal("expected stalled navigation cancellation")
	}
	select {
	case conn := <-accepted:
		defer func() { _ = conn.Close() }()
	case <-time.After(time.Second):
		t.Fatal("browser did not reach stalled server")
	}
	rows, err := processRows()
	if err != nil {
		t.Fatal(err)
	}
	owned := map[int]bool{r.cmd.Process.Pid: true}
	for changed := true; changed; {
		changed = false
		for _, row := range rows {
			if owned[row.ppid] && !owned[row.pid] {
				owned[row.pid] = true
				changed = true
			}
		}
	}
	if len(owned) < 2 {
		t.Fatal("expected Chrome descendants")
	}
	if err := r.close(); err != nil {
		t.Fatal(err)
	}
	for pid := range owned {
		output, err := exec.Command("/bin/ps", "-o", "stat=", "-p", jsonNumber(pid)).Output()
		if err == nil && !strings.Contains(string(output), "Z") {
			t.Errorf("owned process remains alive: %d %s", pid, output)
		}
	}
}

func TestRuntimeDoesNotRetryAfterSend(t *testing.T) {
	r := helperRuntime(t)
	_, err := r.request(t.Context(), map[string]any{"action": "disconnect"})
	var transport transportError
	if !errors.As(err, &transport) {
		t.Fatalf("expected transport failure: %v", err)
	}
	sent, err := os.ReadFile(filepath.Join(r.dir, "sent"))
	if err != nil {
		t.Fatal(err)
	}
	if string(sent) != "sent\n" {
		t.Fatalf("retried command: %q", sent)
	}
}

func TestRuntimeCompletedContextCannotCancelNextRequest(t *testing.T) {
	r := helperRuntime(t)
	for range 100 {
		ctx, cancel := context.WithCancel(t.Context())
		_, err := r.request(ctx, map[string]any{"action": "ok"})
		cancel()
		if err != nil {
			t.Fatal(err)
		}
		if _, err := r.request(t.Context(), map[string]any{"action": "ok"}); err != nil {
			t.Fatal(err)
		}
	}
}

func TestRuntimeCanceledStartupStopsDescendants(t *testing.T) {
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	marker := filepath.Join(t.TempDir(), "started")
	env := append(
		os.Environ(),
		"EV_RUNTIME_HELPER=1",
		"EV_BROWSER_BIN="+binary,
		"EV_RUNTIME_STARTUP_STALL="+marker,
	)
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	owner, startupErr := startRuntime(ctx, t.TempDir(), env)
	if !errors.Is(startupErr, context.DeadlineExceeded) {
		t.Fatalf("startup cancellation: %v", startupErr)
	}
	if owner != nil {
		t.Cleanup(func() { _ = syscall.Kill(-owner.cmd.Process.Pid, syscall.SIGKILL) })
	}
	data, err := os.ReadFile(marker)
	if err != nil {
		t.Fatal(err)
	}
	var started struct {
		PID int    `json:"pid"`
		Dir string `json:"dir"`
	}
	if err := json.Unmarshal(data, &started); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(started.Dir); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("scratch retained: %v; startup: %v", err, startupErr)
	}
	output, err := exec.Command("/bin/ps", "-o", "stat=", "-p", jsonNumber(started.PID)).Output()
	if err == nil && !strings.Contains(string(output), "Z") {
		t.Fatalf("startup child remains alive: %d %s", started.PID, output)
	}
}

func TestRuntimeSessionPathLookup(t *testing.T) {
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	if err := os.Symlink(binary, filepath.Join(dir, "agent-browser")); err != nil {
		t.Fatal(err)
	}
	env := append(os.Environ(), "EV_RUNTIME_HELPER=1", "EV_BROWSER_BIN=", "PATH="+dir)
	r, err := startRuntime(t.Context(), dir, env)
	if err != nil {
		t.Fatal(err)
	}
	if err := r.close(); err != nil {
		t.Fatal(err)
	}
}

func TestRuntimeRealUnexpectedExit(t *testing.T) {
	binary := os.Getenv("EV_BROWSER_TEST_BIN")
	if binary == "" {
		t.Skip("set EV_BROWSER_TEST_BIN to pinned native binary")
	}
	start := func() *runtime {
		r, err := startRuntime(
			t.Context(),
			t.TempDir(),
			append(os.Environ(), "EV_BROWSER_BIN="+binary),
		)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() {
			if err := r.close(); err != nil {
				t.Error(err)
			}
		})
		if _, err := r.request(
			t.Context(),
			map[string]any{"action": "navigate", "url": "about:blank"},
		); err != nil {
			t.Fatal(err)
		}
		return r
	}
	r, other := start(), start()
	rows, err := processRows()
	if err != nil {
		t.Fatal(err)
	}
	owned := map[int]bool{r.cmd.Process.Pid: true}
	for changed := true; changed; {
		changed = false
		for _, row := range rows {
			if owned[row.ppid] && !owned[row.pid] {
				owned[row.pid] = true
				changed = true
			}
		}
	}
	if err := r.cmd.Process.Kill(); err != nil {
		t.Fatal(err)
	}
	select {
	case <-r.done:
	case <-time.After(10 * time.Second):
		t.Fatal("exit cleanup stalled")
	}
	for pid := range owned {
		output, err := exec.Command("/bin/ps", "-o", "stat=", "-p", jsonNumber(pid)).Output()
		if err == nil && !strings.Contains(string(output), "Z") {
			t.Errorf("crashed daemon descendant alive: %d %s", pid, output)
		}
	}
	if err := r.close(); err != nil {
		t.Error(err)
	}
	if _, err := os.Stat(r.dir); !errors.Is(err, os.ErrNotExist) {
		t.Errorf("scratch remains: %v", err)
	}
	if _, err := other.request(
		t.Context(),
		map[string]any{"action": "navigate", "url": "about:blank"},
	); err != nil {
		t.Fatalf("unrelated browser harmed: %v", err)
	}
}

func TestRuntimeUnexpectedExit(t *testing.T) {
	r, other := helperRuntime(t), helperRuntime(t)
	data, err := r.request(t.Context(), map[string]any{"action": "profilechild"})
	if err != nil {
		t.Fatal(err)
	}
	var pid int
	if err := json.Unmarshal(data, &pid); err != nil {
		t.Fatal(err)
	}
	if err := r.cmd.Process.Kill(); err != nil {
		t.Fatal(err)
	}
	select {
	case <-r.done:
	case <-time.After(10 * time.Second):
		t.Fatal("cleanup stalled")
	}
	if err := r.close(); err != nil {
		t.Fatal(err)
	}
	output, err := exec.Command("/bin/ps", "-o", "stat=", "-p", jsonNumber(pid)).Output()
	if err == nil && !strings.Contains(string(output), "Z") {
		t.Fatalf("profile child alive: %s", output)
	}
	if _, err := other.request(t.Context(), map[string]any{"action": "ok"}); err != nil {
		t.Fatalf("unrelated runtime harmed: %v", err)
	}
}

func TestRuntimeRejectSpecialExecutable(t *testing.T) {
	fifo := filepath.Join(t.TempDir(), "fifo")
	if err := syscall.Mkfifo(fifo, 0o700); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{fifo, t.TempDir()} {
		if err := validateNative(path); err == nil {
			t.Fatalf("accepted %s", path)
		}
	}
}

func TestRuntimeVersionFailure(t *testing.T) {
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, mode := range []string{"fail", "wrong", "stall"} {
		t.Run(mode, func(t *testing.T) {
			timeout := 2 * time.Second
			if mode == "stall" {
				timeout = 100 * time.Millisecond
			}
			ctx, cancel := context.WithTimeout(t.Context(), timeout)
			defer cancel()
			_, err := startRuntime(
				ctx,
				t.TempDir(),
				append(
					os.Environ(),
					"EV_RUNTIME_HELPER=1",
					"EV_BROWSER_BIN="+binary,
					"EV_RUNTIME_VERSION="+mode,
				),
			)
			if err == nil {
				t.Fatal("accepted invalid version")
			}
		})
	}
}

func TestParseProcessRow(t *testing.T) {
	for _, tc := range []struct {
		name string
		line string
		want processRow
	}{
		{"linux kernel thread", "2 0 0", processRow{pid: 2}},
		{"userspace process", "123 1 123", processRow{pid: 123, ppid: 1, group: 123}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			got, err := parseProcessRow(strings.Fields(tc.line))
			if err != nil {
				t.Fatal(err)
			}
			if got.pid != tc.want.pid || got.ppid != tc.want.ppid || got.group != tc.want.group {
				t.Fatalf("parsed %+v, want %+v", got, tc.want)
			}
		})
	}
	for _, line := range []string{"0 0 0", "-2 0 0", "2 -1 0", "2 0 -1", "2 0 invalid"} {
		t.Run(line, func(t *testing.T) {
			if _, err := parseProcessRow(strings.Fields(line)); err == nil {
				t.Fatal("accepted invalid process identity")
			}
		})
	}
}

func TestFreezeDescendantsIgnoresUnrelatedKernelThread(t *testing.T) {
	row, err := parseProcessRow(strings.Fields("2 0 0"))
	if err != nil {
		t.Fatal(err)
	}
	owned := map[int]bool{os.Getpid(): true}
	added, err := freezeDescendants([]processRow{row}, owned, syscall.Getpgrp())
	if err != nil {
		t.Fatal(err)
	}
	if added || len(owned) != 1 || owned[row.pid] {
		t.Fatalf("unrelated kernel thread selected for signaling: added=%v owned=%v", added, owned)
	}
}
