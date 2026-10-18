package tool

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestEditFileSymlink(t *testing.T) {
	dir := t.TempDir()
	target := filepath.Join(dir, "target")
	link := filepath.Join(dir, "link")
	if err := os.WriteFile(target, []byte("before\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("target", link); err != nil {
		t.Fatal(err)
	}
	if _, _, err := editFile(link, "before", "after"); err != nil {
		t.Fatal(err)
	}
	info, err := os.Lstat(link)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode()&os.ModeSymlink == 0 {
		t.Error("edit replaced the symlink")
	}
	data, err := os.ReadFile(target)
	if err != nil {
		t.Fatal(err)
	}
	if string(data) != "after\n" {
		t.Errorf("target = %q, want after newline", data)
	}
}

// TestEditEffectNamesTheLinkTarget shows, in ask mode, the file an edit
// through a symlink writes, which may be outside the session directory.
func TestEditEffectNamesTheLinkTarget(t *testing.T) {
	dir := t.TempDir()
	outside := filepath.Join(t.TempDir(), "outside.txt")
	if err := os.WriteFile(outside, []byte("x\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(dir, "link")); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "plain"), []byte("x\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	edit := files{dir: dir}.edit()
	effect := edit.Effect(json.RawMessage(`{"path":"link"}`))
	if !strings.Contains(effect, "outside.txt") {
		t.Errorf("effect through a link = %q, want it to name outside.txt", effect)
	}
	plain := edit.Effect(json.RawMessage(`{"path":"plain"}`))
	if want := "edit " + filepath.Join(dir, "plain"); plain != want {
		t.Errorf("effect = %q, want %q", plain, want)
	}
}
