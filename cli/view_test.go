package cli

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestFindViewer(t *testing.T) {
	dir := t.TempDir()
	exe := filepath.Join(dir, "ev")
	beside := filepath.Join(dir, viewerName)
	notFound := func(string) (string, error) { return "", errors.New("not found") }
	onPath := func(string) (string, error) { return "/opt/bin/ev-view", nil }

	if _, err := findViewer(exe, notFound); !errors.Is(err, errNoViewer) {
		t.Fatalf("missing viewer: %v", err)
	}
	if got, err := findViewer(exe, onPath); err != nil || got != "/opt/bin/ev-view" {
		t.Fatalf("on PATH: %q, %v", got, err)
	}
	// a file that cannot run is not the viewer.
	if err := os.WriteFile(beside, []byte("#!/bin/sh\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if got, _ := findViewer(exe, onPath); got != "/opt/bin/ev-view" {
		t.Fatalf("not executable: %q", got)
	}
	if err := os.Chmod(beside, 0o755); err != nil {
		t.Fatal(err)
	}
	if got, err := findViewer(exe, onPath); err != nil || got != beside {
		t.Fatalf("beside ev: %q, %v", got, err)
	}
}

func TestOpensWindow(t *testing.T) {
	for args, want := range map[string]bool{
		"":              true,
		"open 3f2a":     true,
		".":             true,
		"./open":        true,
		"settings":      true,
		"sessions":      false,
		"dump --live x": false,
	} {
		if got := opensWindow(strings.Fields(args)); got != want {
			t.Errorf("%q: got %v", args, got)
		}
	}
}
