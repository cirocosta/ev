package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestFileDumpAndHelpDoNotStartServer(t *testing.T) {
	if testing.Short() {
		t.Skip("builds the CLI")
	}
	dir, err := os.MkdirTemp("/tmp", "ev-dump-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	exe := filepath.Join(dir, "ev")
	if out, err := exec.Command("go", "build", "-o", exe, "../../cmd/ev").
		CombinedOutput(); err != nil {
		t.Fatalf("build: %v\n%s", err, out)
	}
	if err := os.WriteFile(
		filepath.Join(dir, "ev-view"),
		[]byte(
			"#!/bin/sh\ncase \"$*\" in *--live*) echo dump-usage-diagnostic >&2; exit 2;; esac\necho offline-dump\n",
		),
		0o755,
	); err != nil {
		t.Fatal(err)
	}
	home := filepath.Join(dir, "home")
	if err := os.Mkdir(home, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(home, "settings.json"),
		[]byte(`{"tailscale":false}`),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	state := filepath.Join(dir, "state")
	env := append(os.Environ(), "EV_STATE="+state, "EV_HOME="+home)
	t.Cleanup(func() {
		cmd := exec.Command(exe, "stop")
		cmd.Env = env
		_ = cmd.Run()
	})
	for _, args := range [][]string{
		{"view", "dump", "--help"},
		{"view", "dump", "--full", "session.jsonl"},
		{"view", "dump", "--live"},
		{"view", "dump", "--live", "--unknown"},
		{"view", "dump", "--live", "--help"},
		{"view", "dump", "--live", "id", "extra"},
		{"view", "dump", "--live", "--full", "--full", "id"},
	} {
		cmd := exec.Command(exe, args...)
		cmd.Env = env
		out, err := cmd.CombinedOutput()
		want := 0
		if slices.Contains(args, "--live") {
			want = 2
		}
		if cmd.ProcessState == nil || cmd.ProcessState.ExitCode() != want {
			t.Fatalf("%v: want exit %d, got %v\n%s", args, want, err, out)
		}
		if want == 2 && strings.Count(string(out), "dump-usage-diagnostic") != 1 {
			t.Fatalf("%v: diagnostic must appear once: %s", args, out)
		}
		if _, err := os.Stat(filepath.Join(state, "ev.sock")); !os.IsNotExist(err) {
			t.Fatalf("%v started a server: %v", args, err)
		}
	}
}
