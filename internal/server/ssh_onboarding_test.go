package server

import (
	"context"
	"crypto/sha256"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestSSHOnboardingLocalOnly(t *testing.T) {
	h := Handler(Config{}, false, "token")
	for _, path := range []string{"/v1/ssh/aliases", "/v1/ssh/operations/id"} {
		req := httptest.NewRequest(http.MethodGet, path, nil)
		req.Header.Set("Authorization", "Bearer token")
		w := httptest.NewRecorder()
		h.ServeHTTP(w, req)
		if w.Code != http.StatusForbidden {
			t.Fatalf("%s: %d %s", path, w.Code, w.Body.String())
		}
	}
}

func TestSSHSetupConfirmation(t *testing.T) {
	s := newSSHOnboarding(context.Background(), "")
	check := sshRequest{ID: "check", Host: "alias", Action: "check", Socket: "/tmp/ev.sock"}
	s.records[check.ID] = &sshRecord{request: check, op: sshOperation{State: "needs_start"}}
	request := check
	request.ID = "setup"
	request.Previous = "check"
	request.Action = "start"
	changed := request
	changed.Host = "other"
	if s.confirm(changed) == nil {
		t.Fatal("accepted changed host")
	}
	changed = request
	changed.Action = "install"
	if s.confirm(changed) == nil {
		t.Fatal("accepted wrong action")
	}
	if err := s.confirm(request); err != nil {
		t.Fatal(err)
	}
	if s.confirm(request) == nil {
		t.Fatal("reused confirmation")
	}
}

func TestSSHScannerSpecialAndBounds(t *testing.T) {
	d := t.TempDir()
	fifo := filepath.Join(d, "fifo")
	if err := syscall.Mkfifo(fifo, 0o600); err != nil {
		t.Fatal(err)
	}
	p := filepath.Join(d, "config")
	if err := os.WriteFile(
		p,
		[]byte("Host first\n"+strings.Repeat("x", 20000)+"\nHost hidden\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	got := scanSSHAliases([]string{fifo, p}, d)
	if len(got.Aliases) != 1 || len(got.Warnings) < 3 {
		t.Fatalf("%+v", got)
	}
}

func TestSSHOnboardingFixedCommand(t *testing.T) {
	cmd := onboardingCommand(
		t.Context(),
		sshRequest{Host: "alias", Config: "/tmp/config"},
		"printf '%s' \"$1\"",
		"a'b",
	)
	args := strings.Join(cmd.Args, " ")
	for _, want := range []string{"StrictHostKeyChecking=yes", "BatchMode=yes", "RemoteCommand=none", "RequestTTY=no", "ControlMaster=no", "PermitLocalCommand=no", "ClearAllForwardings=yes"} {
		if !strings.Contains(args, want) {
			t.Fatalf("missing %s: %s", want, args)
		}
	}
	if strings.Contains(args, " -N ") || strings.Contains(args, " -n ") {
		t.Fatalf("discovery cannot use master-only switches: %s", args)
	}
}

func TestSSHStartNeverTouchesExistingSocket(t *testing.T) {
	d := t.TempDir()
	p := filepath.Join(d, "ev.sock")
	if err := os.WriteFile(p, []byte("existing"), 0o600); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("sh", "-c", sshStartScript, "sh", "/does/not/exist", p, "start")
	if err := cmd.Run(); err == nil {
		t.Fatal("started with existing socket")
	}
	got, _ := os.ReadFile(p)
	if string(got) != "existing" {
		t.Fatal("modified existing server socket")
	}
}

func TestSSHCancelledProgressStaysCancelled(t *testing.T) {
	s := newSSHOnboarding(t.Context(), "")
	s.records["id"] = &sshRecord{op: sshOperation{State: "cancelled"}}
	s.update("id", "running", "starting", "bad")
	if s.records["id"].op.State != "cancelled" {
		t.Fatal("progress revived cancellation")
	}
}

func TestSSHInstallDigestAndNoOverwrite(t *testing.T) {
	home := t.TempDir()
	payload := "worker payload"
	digest := fmt.Sprintf("%x", sha256.Sum256([]byte(payload)))
	run := func(hash string) error {
		cmd := exec.Command("sh", "-c", sshInstallScript, "sh", hash, strings.Repeat("a", 64))
		cmd.Env = append(os.Environ(), "HOME="+home)
		cmd.Stdin = strings.NewReader(payload)
		return cmd.Run()
	}
	if run(strings.Repeat("0", 64)) == nil {
		t.Fatal("accepted wrong digest")
	}
	if err := run(digest); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(home, ".local/share/ev/ssh/bin", digest, "ev")
	if err := os.WriteFile(path, []byte("existing"), 0o700); err != nil {
		t.Fatal(err)
	}
	if run(digest) == nil {
		t.Fatal("overwrote existing executable")
	}
	got, _ := os.ReadFile(path)
	if string(got) != "existing" {
		t.Fatal("changed executable")
	}
}

func TestSSHOperationCancellationAndBusy(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(
		filepath.Join(dir, "ssh"),
		[]byte("#!/bin/sh\nsleep 20\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", dir+string(os.PathListSeparator)+os.Getenv("PATH"))
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	s := newSSHOnboarding(ctx, "")
	op, err := s.begin(sshRequest{ID: "one", Host: "alias", Action: "check"})
	if err != nil {
		t.Fatal(err)
	}
	if op.State != "running" {
		t.Fatalf("%+v", op)
	}
	if _, err := s.begin(sshRequest{ID: "two", Host: "alias", Action: "check"}); err == nil {
		t.Fatal("allowed concurrent operation")
	}
	h := Handler(Config{sshOnboarding: s}, true, "")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, httptest.NewRequest(http.MethodDelete, "/v1/ssh/operations/one", nil))
	if w.Code != 200 || !strings.Contains(w.Body.String(), `"state":"cancelled"`) {
		t.Fatalf("%d %s", w.Code, w.Body.String())
	}
	done := make(chan struct{})
	go func() { cancel(); s.close(); close(done) }()
	select {
	case <-done:
	case <-time.After(3 * time.Second):
		t.Fatal("cancellation failed to reap SSH")
	}
}

func TestSSHInstallSignalsExit(t *testing.T) {
	for _, sig := range []string{"HUP", "INT", "TERM"} {
		t.Run(sig, func(t *testing.T) {
			if sig == "HUP" && signal.Ignored(syscall.SIGHUP) {
				t.Skip(
					"launcher ignores SIGHUP; POSIX shells cannot trap inherited ignored signals",
				)
			}
			home := t.TempDir()
			// interrupt immediately before upload; an empty upload otherwise passes its digest.
			script := strings.Replace(sshInstallScript, "cat >", "kill -"+sig+" $$\ncat >", 1)
			digest := fmt.Sprintf("%x", sha256.Sum256(nil))
			ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
			defer cancel()
			cmd := exec.CommandContext(
				ctx,
				"sh",
				"-c",
				script,
				"sh",
				digest,
				strings.Repeat("a", 64),
			)
			cmd.Env = append(os.Environ(), "HOME="+home)
			if err := cmd.Run(); err == nil {
				t.Fatal("continued installation after signal")
			}
			matches, _ := filepath.Glob(filepath.Join(home, ".local/share/ev/ssh/bin", digest, "*"))
			if len(matches) != 0 {
				t.Fatalf("left files: %v", matches)
			}
		})
	}
}

func TestSSHExistingEndpointNotSetup(t *testing.T) {
	got := sshSetupNeeded(sshDiscovery{socket: "/tmp/ev.sock", binary: "/bin/ev"})
	if got.State != "failed" {
		t.Fatalf("offered setup for unclassified endpoint: %+v", got)
	}
}

func TestSSHConfirmationBindsDiscovery(t *testing.T) {
	original := sshDiscovery{
		socket:   "/tmp/ev.sock",
		binary:   "/bin/ev",
		os:       "linux",
		arch:     "amd64",
		endpoint: "absent",
	}
	for _, field := range []string{"socket", "binary", "os", "arch", "endpoint"} {
		t.Run(field, func(t *testing.T) {
			s := newSSHOnboarding(t.Context(), "")
			s.records["check"] = &sshRecord{discovery: original}
			changed := original
			switch field {
			case "socket":
				changed.socket = "/other/ev.sock"
			case "binary":
				changed.binary = "/other/ev"
			case "os":
				changed.os = "darwin"
			case "arch":
				changed.arch = "arm64"
			case "endpoint":
				changed.endpoint = "socket"
			}
			r := sshRequest{Action: "start", Previous: "check"}
			if err := s.bindDiscovery(r, changed); err == nil {
				t.Fatal("accepted changed discovery")
			}
			if err := s.bindDiscovery(r, original); err != nil {
				t.Fatal(err)
			}
		})
	}
}

func TestSSHDiscoveryEndpointTypes(t *testing.T) {
	for _, kind := range []string{"absent", "socket", "symlink", "other"} {
		t.Run(kind, func(t *testing.T) {
			home, err := os.MkdirTemp("/tmp", "ev-disc-")
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = os.RemoveAll(home) })
			path := filepath.Join(home, "ev.sock")
			switch kind {
			case "socket":
				listener, err := net.Listen("unix", path)
				if err != nil {
					t.Fatal(err)
				}
				defer func() { _ = listener.Close() }()
			case "symlink":
				if err := os.Symlink("missing", path); err != nil {
					t.Fatal(err)
				}
			case "other":
				if err := os.WriteFile(path, nil, 0o600); err != nil {
					t.Fatal(err)
				}
			}
			cmd := exec.Command("sh", "-c", sshDiscoverScript, "sh", path)
			cmd.Env = append(os.Environ(), "HOME="+home)
			output, err := cmd.Output()
			if err != nil {
				t.Fatal(err)
			}
			parts := strings.Split(strings.TrimSuffix(string(output), "\n"), "\n")
			if len(parts) != 6 || parts[0] != "EVSSH2" || parts[1] != path || parts[5] != kind {
				t.Fatalf("%q", output)
			}
			got := sshSetupNeeded(sshDiscovery{endpoint: kind, binary: "/bin/ev"})
			want := "failed"
			if kind == "absent" {
				want = "needs_start"
			}
			if got.State != want {
				t.Fatalf("%+v", got)
			}
		})
	}
}
