package fsutil

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestReplaceAndReadPrivate(t *testing.T) {
	ctx := context.Background()
	path := filepath.Join(t.TempDir(), "state", "file.json")
	if err := Replace(ctx, path, []byte("one")); err != nil {
		t.Fatal(err)
	}
	if err := Replace(ctx, path, []byte("two")); err != nil {
		t.Fatal(err)
	}
	data, err := ReadPrivate(ctx, path, 16)
	if err != nil || string(data) != "two" {
		t.Fatalf("read = %q, %v", data, err)
	}
	if _, err := ReadPrivate(ctx, path, 2); err == nil {
		t.Error("expected size limit error")
	}
	if err := os.Chmod(path, 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := ReadPrivate(ctx, path, 16); err == nil {
		t.Error("expected permission error")
	}
	entries, _ := os.ReadDir(filepath.Dir(path))
	if len(entries) != 1 {
		t.Errorf("leftover temp files: %v", entries)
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
	if _, err := ReadPrivate(context.Background(), link, 16); err == nil {
		t.Error("expected symlink error")
	}
}

func TestAcquireIsExclusive(t *testing.T) {
	dir := t.TempDir()
	if err := os.Chmod(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, "lock")
	lock, err := Acquire(context.Background(), path)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
	defer cancel()
	if _, err := Acquire(ctx, path); err == nil {
		t.Fatal("second lock acquired while first is held")
	}
	if err := lock.Close(); err != nil {
		t.Fatal(err)
	}
	again, err := Acquire(context.Background(), path)
	if err != nil {
		t.Fatal(err)
	}
	_ = again.Close()
}
