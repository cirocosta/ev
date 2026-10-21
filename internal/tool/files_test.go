package tool

import (
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestWriteFileUmask(t *testing.T) {
	mask := os.Getenv("EV_TEST_WRITE_FILE_UMASK")
	if mask == "" {
		for _, mask := range []string{"022", "077"} {
			t.Run(mask, func(t *testing.T) {
				// change the mask only in a child shell, never in the shared test process.
				cmd := exec.CommandContext(
					t.Context(),
					"sh",
					"-c",
					`umask "$1"; shift; exec "$@"`,
					"sh",
					mask,
					os.Args[0],
					"-test.v",
					"-test.run=^TestWriteFile(Umask|PreservesMode)$",
				)
				cmd.Env = append(os.Environ(), "EV_TEST_WRITE_FILE_UMASK="+mask)
				if out, err := cmd.CombinedOutput(); err != nil {
					t.Fatalf("umask %s: %v\n%s", mask, err, out)
				}
			})
		}
		return
	}
	want := os.FileMode(0o644)
	if mask == "077" {
		want = 0o600
	}
	dir := t.TempDir()
	control := filepath.Join(dir, "control")
	if err := os.WriteFile(control, []byte("content"), 0o644); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(control)
	if err != nil || info.Mode().Perm() != want {
		t.Fatalf("control must have mode %04o under umask %s: %v, %v", want, mask, info, err)
	}
	path := filepath.Join(dir, "created")
	if err := writeFile(path, "content"); err != nil {
		t.Fatal(err)
	}
	info, err = os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if mode := info.Mode().Perm(); mode != want {
		t.Fatalf("new file mode = %04o, want %04o under umask %s", mode, want, mask)
	}
}

func TestWriteFilePreservesMode(t *testing.T) {
	path := filepath.Join(t.TempDir(), "existing")
	if err := os.WriteFile(path, []byte("before"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(path, 0o640); err != nil {
		t.Fatal(err)
	}
	if err := writeFile(path, "after"); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if mode := info.Mode().Perm(); mode != 0o640 {
		t.Fatalf("replacement mode = %04o, want 0640", mode)
	}
}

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
