//go:build linux && cowexperiment

package project

import (
	"bytes"
	"encoding/binary"
	"io"
	"os"
	"path/filepath"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

// TestCOWLargeCopyUpAndFileAPIs observes upper-layer accounting separately from
// logical bytes. It exercises mmap and inotify, not an editor or build system.
func TestCOWLargeCopyUpAndFileAPIs(t *testing.T) {
	l := newCOWLab(t)
	l.prepare("seed", "")
	path, done := l.mounted("seed")
	const size = 32 << 20
	large := filepath.Join(path, "large")
	f, err := os.Create(large)
	l.check(err)
	block := bytes.Repeat([]byte{'a'}, 1<<20)
	for range size / len(block) {
		_, err = f.Write(block)
		l.check(err)
	}
	l.check(f.Close())
	l.check(syncTree(path))
	done()
	l.check(l.snaps.Commit(l.ctx, "base", "seed"))
	l.prepare("writer", "base")
	l.prepare("sibling", "base")
	writer, doneWriter := l.mounted("writer")
	sibling, _ := l.mounted("sibling")
	before, err := l.snaps.Usage(l.ctx, "writer")
	l.check(err)
	measureCOW(t, "large32m/one_byte_copy_up_sync", 0, func() {
		f, err := os.OpenFile(filepath.Join(writer, "large"), os.O_RDWR, 0)
		l.check(err)
		_, err = f.WriteAt([]byte{'b'}, 0)
		l.check(err)
		l.check(f.Sync())
		l.check(f.Close())
	})
	after, err := l.snaps.Usage(l.ctx, "writer")
	l.check(err)
	cowPrintJSON(
		t,
		"COW_COPYUP",
		map[string]any{
			"logical_file_bytes":  size,
			"modified_bytes":      1,
			"upper_before_bytes":  before.Size,
			"upper_after_bytes":   after.Size,
			"upper_before_inodes": before.Inodes,
			"upper_after_inodes":  after.Inodes,
		},
	)
	assertCOWByte(t, filepath.Join(sibling, "large"), 'a')
	testCOWMmap(t, filepath.Join(writer, "large"))
	testCOWWatch(t, writer)
	doneWriter()
	writer, _ = l.mounted("writer")
	assertCOWByte(t, filepath.Join(writer, "large"), 'c')
	assertCOWByte(t, filepath.Join(sibling, "large"), 'a')
}

func assertCOWByte(t *testing.T, path string, want byte) {
	t.Helper()
	f, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = f.Close() }()
	var value [1]byte
	if _, err := io.ReadFull(f, value[:]); err != nil || value[0] != want {
		t.Fatalf("%s: byte %q error %v, want %q", path, value, err, want)
	}
}

func testCOWMmap(t *testing.T, path string) {
	t.Helper()
	f, err := os.OpenFile(path, os.O_RDWR, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = f.Close() }()
	mapped, err := unix.Mmap(int(f.Fd()), 0, 4096, unix.PROT_READ|unix.PROT_WRITE, unix.MAP_SHARED)
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := unix.Munmap(mapped); err != nil {
			t.Error(err)
		}
	}()
	if mapped[0] != 'b' {
		t.Fatal("mmap did not observe copied-up write")
	}
	mapped[0] = 'c'
	if err := unix.Msync(mapped, unix.MS_SYNC); err != nil {
		t.Fatal(err)
	}
	if err := f.Sync(); err != nil {
		t.Fatal(err)
	}
}

func testCOWWatch(t *testing.T, path string) {
	t.Helper()
	fd, err := unix.InotifyInit1(unix.IN_CLOEXEC | unix.IN_NONBLOCK)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = unix.Close(fd) }()
	watch, err := unix.InotifyAddWatch(fd, path, unix.IN_CREATE|unix.IN_MOVED_TO)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _, _ = unix.InotifyRmWatch(fd, uint32(watch)) }()
	if err := os.WriteFile(filepath.Join(path, "watched.tmp"), []byte("saved"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(
		filepath.Join(path, "watched.tmp"),
		filepath.Join(path, "watched"),
	); err != nil {
		t.Fatal(err)
	}
	polls := []unix.PollFd{{Fd: int32(fd), Events: unix.POLLIN}}
	n, err := unix.Poll(polls, int(time.Second.Milliseconds()))
	if err != nil || n != 1 {
		t.Fatalf("inotify did not observe workspace save: %d %v", n, err)
	}
	var events [4096]byte
	n, err = unix.Read(fd, events[:])
	if err != nil || n < unix.SizeofInotifyEvent {
		t.Fatalf("inotify returned no event: %d %v", n, err)
	}
	found := false
	for offset := 0; offset+unix.SizeofInotifyEvent <= n; {
		record := events[offset:n]
		mask := binary.NativeEndian.Uint32(record[4:8])
		length := int(binary.NativeEndian.Uint32(record[12:16]))
		end := offset + unix.SizeofInotifyEvent + length
		if end > n {
			t.Fatal("truncated inotify record")
		}
		name := string(bytes.TrimRight(events[offset+unix.SizeofInotifyEvent:end], "\x00"))
		if mask&unix.IN_MOVED_TO != 0 && name == "watched" {
			found = true
		}
		offset = end
	}
	if !found {
		t.Fatal("inotify did not report the saved destination rename")
	}
}
