//go:build darwin || linux

package nativefile

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

func fixture(t *testing.T, content string) (string, *Handle, File) {
	t.Helper()
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "note"), []byte(content), 0o640); err != nil {
		t.Fatal(err)
	}
	h, err := Open(dir, "note")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(h.Close)
	f, err := h.Read()
	if err != nil {
		t.Fatal(err)
	}
	return dir, h, f
}

func TestAtomicSavePinsParentAndReturnsCommittedVersion(t *testing.T) {
	dir, h, f := fixture(t, "old\r\n")
	moved := dir + "-moved"
	if err := os.Rename(dir, moved); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(moved) })
	if err := os.Mkdir(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	f.Content = "new\r\n"
	before, saved, committed, err := h.Save(f)
	if err != nil || !committed {
		t.Fatalf("commit %v: %v", committed, err)
	}
	if before.Content != "old\r\n" {
		t.Fatalf("replaced %q", before.Content)
	}
	now, err := h.Read()
	if err != nil || now != saved {
		t.Fatalf("version describes different bytes: %+v %+v %v", now, saved, err)
	}
	if _, err := os.Stat(filepath.Join(dir, "note")); !os.IsNotExist(err) {
		t.Fatalf("save escaped pinned parent: %v", err)
	}
	data, err := os.ReadFile(filepath.Join(moved, "note"))
	if err != nil || string(data) != f.Content {
		t.Fatalf("content %q: %v", data, err)
	}
}

func TestConflictIncludesFileIdentity(t *testing.T) {
	dir, h, f := fixture(t, "same")
	replacement := filepath.Join(dir, "replacement")
	if err := os.WriteFile(replacement, []byte("same"), 0o640); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(replacement, filepath.Join(dir, "note")); err != nil {
		t.Fatal(err)
	}
	f.Content = "overwrite"
	if _, _, committed, err := h.Save(f); !errors.Is(err, ErrConflict) || committed {
		t.Fatalf("commit %v: %v", committed, err)
	}
}

func TestRejectUnsupportedContentAndLinks(t *testing.T) {
	for _, c := range []struct{ name, content string }{{"invalid", string([]byte{255})}, {"large", strings.Repeat("a", MaxSize+1)}} {
		t.Run(c.name, func(t *testing.T) {
			dir := t.TempDir()
			if err := os.WriteFile(
				filepath.Join(dir, "note"),
				[]byte(c.content),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			h, err := Open(dir, "note")
			if err != nil {
				t.Fatal(err)
			}
			defer h.Close()
			if _, err := h.Read(); err == nil {
				t.Fatal("unsupported content opened")
			}
		})
	}
	dir, h, f := fixture(t, "old")
	if err := os.Mkdir(filepath.Join(dir, "real"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("real", filepath.Join(dir, "alias")); err != nil {
		t.Fatal(err)
	}
	if other, err := Open(dir, "alias/note"); err == nil {
		other.Close()
		t.Fatal("directory symlink accepted")
	}
	if err := unix.Mkfifo(filepath.Join(dir, "fifo"), 0o600); err != nil {
		t.Fatal(err)
	}
	fifo, err := Open(dir, "fifo")
	if err != nil {
		t.Fatal(err)
	}
	defer fifo.Close()
	if _, err := fifo.Read(); err == nil {
		t.Fatal("fifo accepted")
	}
	f.Content = strings.Repeat("a", MaxSize+1)
	if _, _, committed, err := h.Save(f); err == nil || committed {
		t.Fatal("oversize save committed")
	}
}

func TestRejectMetadataRatherThanDiscardIt(t *testing.T) {
	dir, h, _ := fixture(t, "old")
	path := filepath.Join(dir, "note")
	if err := unix.Setxattr(path, "user.ev_test", []byte("value"), 0); err != nil {
		t.Skipf("xattr unavailable: %v", err)
	}
	if _, err := h.Read(); err == nil {
		t.Fatal("extended metadata would be lost")
	}
}

func TestSaveRemovesStaleTemporaryFiles(t *testing.T) {
	dir, h, f := fixture(t, "old")
	old := time.Now().Add(-2 * staleTemp)
	write := func(name string, at time.Time) string {
		path := filepath.Join(dir, name)
		if err := os.WriteFile(path, []byte("x"), 0o600); err != nil {
			t.Fatal(err)
		}
		if err := os.Chtimes(path, at, at); err != nil {
			t.Fatal(err)
		}
		return path
	}
	stale := write(tempPrefix+strings.Repeat("A", 26), old)
	fresh := write(tempPrefix+strings.Repeat("B", 26), time.Now())
	other := write(tempPrefix+"notours", old)
	f.Content = "new"
	if _, _, committed, err := h.Save(f); err != nil || !committed {
		t.Fatalf("commit %v: %v", committed, err)
	}
	if _, err := os.Stat(stale); !os.IsNotExist(err) {
		t.Fatalf("stale temporary file kept: %v", err)
	}
	for _, path := range []string{fresh, other} {
		if _, err := os.Stat(path); err != nil {
			t.Fatalf("removed %s: %v", path, err)
		}
	}
}
