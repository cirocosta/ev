package session

import (
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
)

func TestManagedInstructionsBoundary(t *testing.T) {
	root := t.TempDir()
	work := filepath.Join(root, "work")
	config := filepath.Join(root, "config")
	for _, dir := range []string{root, work, config} {
		if err := os.MkdirAll(dir, 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(
			filepath.Join(dir, "AGENTS.md"),
			[]byte(filepath.Base(dir)),
			0o600,
		); err != nil {
			t.Fatal(err)
		}
	}
	text := managedInstructions(work, config)
	if strings.Contains(text, "Instructions from "+filepath.Join(root, "AGENTS.md")) ||
		!strings.HasSuffix(text, "\nwork") ||
		!strings.Contains(text, "\nconfig\n") {
		t.Fatal(text)
	}
	if err := os.Remove(filepath.Join(work, "AGENTS.md")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(
		filepath.Join(root, "AGENTS.md"),
		filepath.Join(work, "AGENTS.md"),
	); err != nil {
		t.Fatal(err)
	}
	if text := managedInstructions(work, ""); text != "" {
		t.Fatalf("external instruction: %s", text)
	}
}

func TestInstructionsRejectFIFO(t *testing.T) {
	root := t.TempDir()
	if err := syscall.Mkfifo(filepath.Join(root, "AGENTS.md"), 0o600); err != nil {
		t.Fatal(err)
	}
	if text := projectInstructions(root, filepath.Dir(root), ""); text != "" {
		t.Fatal(text)
	}
}

func TestManagedInstructionsFileBound(t *testing.T) {
	root := t.TempDir()
	path := filepath.Join(root, "AGENTS.md")
	for _, size := range []int{maxInstructionFile, maxInstructionFile + 1} {
		if err := os.WriteFile(path, []byte(strings.Repeat("x", size)), 0o600); err != nil {
			t.Fatal(err)
		}
		text := managedInstructions(root, "")
		if (text != "") != (size <= maxInstructionFile) {
			t.Fatalf("unexpected result for %d-byte file", size)
		}
	}
}
