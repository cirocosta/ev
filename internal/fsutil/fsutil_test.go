package fsutil

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"
)

// privateDir returns an owner-only temporary directory.
func privateDir(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	if err := os.Chmod(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	return dir
}

func TestReplaceAndReadPrivate(t *testing.T) {
	ctx := context.Background()
	dir := privateDir(t)
	path := filepath.Join(dir, "file.json")
	if err := Replace(ctx, path, []byte("one")); err != nil {
		t.Fatal(err)
	}
	if err := Replace(ctx, path, []byte("two")); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(path)
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("stat = %v, %v", info, err)
	}
	data, err := ReadPrivate(path, 16)
	if err != nil || string(data) != "two" {
		t.Fatalf("read = %q, %v", data, err)
	}
	if _, err := ReadPrivate(path, 2); err == nil {
		t.Error("expected size limit error")
	}
	if err := os.Chmod(path, 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := ReadPrivate(path, 16); err == nil {
		t.Error("expected permission error")
	}
	entries, _ := os.ReadDir(dir)
	if len(entries) != 1 {
		t.Errorf("leftover temp files: %v", entries)
	}
	dirInfo, err := os.Stat(dir)
	if err != nil || dirInfo.Mode().Perm() != 0o700 {
		t.Errorf("parent dir = %v, %v", dirInfo, err)
	}
}

func TestReadPrivateRejectsSymlink(t *testing.T) {
	dir := t.TempDir()
	target := filepath.Join(dir, "target")
	if err := os.WriteFile(target, []byte("x"), 0o600); err != nil {
		t.Fatal(err)
	}
	link := filepath.Join(dir, "link")
	if err := os.Symlink(target, link); err != nil {
		t.Fatal(err)
	}
	if _, err := ReadPrivate(link, 16); err == nil {
		t.Error("expected symlink error")
	}
}

func TestLockIsExclusive(t *testing.T) {
	path := filepath.Join(privateDir(t), "lock")
	lock, err := Lock(context.Background(), path)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
	defer cancel()
	if _, err := Lock(ctx, path); err == nil {
		t.Fatal("second lock acquired while first is held")
	}
	if err := lock.Close(); err != nil {
		t.Fatal(err)
	}
	again, err := Lock(context.Background(), path)
	if err != nil {
		t.Fatal(err)
	}
	_ = again.Close()
}

func TestTryLockFailsWhileHeld(t *testing.T) {
	path := filepath.Join(t.TempDir(), "lock")
	held, err := TryLock(path)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := TryLock(path); !errors.Is(err, ErrLocked) {
		t.Fatalf("second lock = %v", err)
	}
	_ = held.Close()
	again, err := TryLock(path)
	if err != nil {
		t.Fatalf("lock after release = %v", err)
	}
	_ = again.Close()
}
