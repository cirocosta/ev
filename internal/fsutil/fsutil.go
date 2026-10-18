// Package fsutil reads and atomically replaces small private files and
// serializes processes with advisory file locks.
package fsutil

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"syscall"
	"time"
)

// ReadPrivate reads an owner-only regular file of at most limit bytes
// without following its final symlink.
func ReadPrivate(path string, limit int64) ([]byte, error) {
	file, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW, 0)
	if err != nil {
		return nil, err
	}
	defer func() { _ = file.Close() }() // read-only cleanup cannot change returned contents.
	info, err := file.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() || info.Size() > limit {
		return nil, fmt.Errorf("file %q is not regular or exceeds %d bytes", path, limit)
	}
	if info.Mode().Perm()&0o077 != 0 {
		return nil, fmt.Errorf("file %q must be accessible only to its owner", path)
	}
	return io.ReadAll(io.LimitReader(file, limit))
}

// Replace atomically and durably replaces path with a 0600 file holding
// data; readers see either the old or the new contents. the parent
// directory must already exist. its mode is neither checked nor changed,
// so a 0700 parent works, and callers that need privacy for the directory
// itself create it with that mode.
func Replace(ctx context.Context, path string, data []byte) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	dir := filepath.Dir(path)
	file, err := os.CreateTemp(dir, ".write-*") // CreateTemp uses mode 0600.
	if err != nil {
		return err
	}
	defer func() { _ = os.Remove(file.Name()) }() // absent after rename; best effort on failure.
	_, writeErr := file.Write(data)
	if err := errors.Join(writeErr, file.Sync(), file.Close()); err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := os.Rename(file.Name(), path); err != nil {
		return err
	}
	handle, err := os.Open(dir)
	if err != nil {
		return err
	}
	return errors.Join(handle.Sync(), handle.Close())
}

// ErrLocked reports that another process holds a lock.
var ErrLocked = errors.New("the lock is held by another process")

// TryLock takes an exclusive advisory lock on path without waiting,
// creating the file with mode 0600, or fails with ErrLocked. closing the
// returned file releases the lock.
func TryLock(path string) (*os.File, error) {
	file, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR|syscall.O_NOFOLLOW, 0o600)
	if err != nil {
		return nil, err
	}
	err = syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB)
	if err == nil {
		return file, nil
	}
	_ = file.Close()
	if errors.Is(err, syscall.EWOULDBLOCK) {
		return nil, ErrLocked
	}
	return nil, err
}

// Lock waits for an exclusive advisory lock on path, retrying TryLock
// until ctx ends. closing the returned file releases the lock.
func Lock(ctx context.Context, path string) (*os.File, error) {
	for {
		file, err := TryLock(path)
		if !errors.Is(err, ErrLocked) {
			return file, err
		}
		select {
		case <-ctx.Done():
			return nil, ctx.Err()
		case <-time.After(lockRetry):
		}
	}
}

const lockRetry = 20 * time.Millisecond
