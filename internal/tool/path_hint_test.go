package tool

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

func TestReadFilePathHint(t *testing.T) {
	for _, missing := range []string{"missing", "missing/parents/file", "dangling"} {
		t.Run(missing, func(t *testing.T) {
			dir := t.TempDir()
			name := "near\n\"by"
			if err := os.WriteFile(
				filepath.Join(dir, name),
				[]byte("SECRET CONTENT"),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			if err := os.Symlink("absent", filepath.Join(dir, "dangling")); err != nil {
				t.Fatal(err)
			}
			args, _ := json.Marshal(map[string]string{"path": missing})
			_, err := (files{dir: dir}).read().Run(t.Context(), args)
			if !errors.Is(err, fs.ErrNotExist) {
				t.Fatalf("cause: %v", err)
			}
			if !strings.Contains(err.Error(), "discovery hint:") ||
				!strings.Contains(err.Error(), strconv.Quote(name)) {
				t.Fatalf("missing hint: %v", err)
			}
			if strings.Contains(err.Error(), "SECRET CONTENT") {
				t.Fatal("read candidate contents")
			}
			_, raw := readText(filepath.Join(dir, missing))
			if strings.Contains(raw.Error(), "discovery hint:") {
				t.Fatal("shared read changed")
			}
		})
	}
}

func TestReadFilePathHintBounds(t *testing.T) {
	t.Run("empty", func(t *testing.T) {
		dir := t.TempDir()
		args, _ := json.Marshal(map[string]string{"path": "missing"})
		_, err := (files{dir: dir}).read().Run(t.Context(), args)
		if !strings.Contains(err.Error(), "no entries") {
			t.Fatalf("%v", err)
		}
	})
	t.Run("traversal", func(t *testing.T) {
		dir := t.TempDir()
		path := filepath.Join(dir, strings.Repeat("absent/", 7), "file")
		args, _ := json.Marshal(map[string]string{"path": path})
		_, err := (files{dir: dir}).read().Run(t.Context(), args)
		if strings.Contains(err.Error(), "discovery hint:") {
			t.Fatalf("exceeded ancestor cap: %v", err)
		}
	})
	t.Run("names", func(t *testing.T) {
		dir := t.TempDir()
		for i := 0; i < 40; i++ {
			if err := os.WriteFile(
				filepath.Join(dir, fmt.Sprintf("%02d-%s", i, strings.Repeat("x", 200))),
				nil,
				0o600,
			); err != nil {
				t.Fatal(err)
			}
		}
		args, _ := json.Marshal(map[string]string{"path": "missing"})
		_, err := (files{dir: dir}).read().Run(t.Context(), args)
		parts := strings.SplitN(err.Error(), "discovery hint:", 2)
		if len(parts) != 2 || len(parts[1])+len("discovery hint:") > 1024 {
			t.Fatalf("hint bound: %v", err)
		}
	})
	t.Run("not directory", func(t *testing.T) {
		dir := t.TempDir()
		path := filepath.Join(dir, "file")
		if err := os.WriteFile(path, nil, 0o600); err != nil {
			t.Fatal(err)
		}
		path = filepath.Join(path, "missing")
		_, want := readText(path)
		args, _ := json.Marshal(map[string]string{"path": path})
		_, got := (files{dir: dir}).read().Run(t.Context(), args)
		if got.Error() != want.Error() {
			t.Fatalf("changed error: %v; want %v", got, want)
		}
	})
}

// the fake rejects unbounded enumeration and records resource cleanup.
type hintTestDirectory struct {
	entries []fs.DirEntry
	err     error
	calls   int
	closed  bool
	t       *testing.T
}

func (d *hintTestDirectory) ReadDir(n int) ([]fs.DirEntry, error) {
	d.calls++
	if n != 32 || d.calls != 1 {
		d.t.Fatalf("enumeration: n=%d calls=%d", n, d.calls)
	}
	return d.entries, d.err
}
func (d *hintTestDirectory) Close() error { d.closed = true; return nil }

func TestPathHintDiscoveryLimits(t *testing.T) {
	t.Run("enumeration and names", func(t *testing.T) {
		fixture := t.TempDir()
		for i := range 32 {
			if err := os.WriteFile(
				filepath.Join(fixture, fmt.Sprintf("entry-%02d", i)),
				nil,
				0o600,
			); err != nil {
				t.Fatal(err)
			}
		}
		sample, err := os.ReadDir(fixture)
		if err != nil {
			t.Fatal(err)
		}
		reversed := append([]fs.DirEntry(nil), sample...)
		for i := range len(reversed) / 2 {
			j := len(reversed) - 1 - i
			reversed[i], reversed[j] = reversed[j], reversed[i]
		}
		dir := &hintTestDirectory{entries: reversed, t: t}
		hint := discoverPathHint(
			"/ancestor/missing",
			func(string) (hintDirectory, error) { return dir, nil },
		)
		if !dir.closed || dir.calls != 1 {
			t.Fatal("directory not closed or enumerated once")
		}
		for i, entry := range sample {
			present := strings.Contains(hint, strconv.Quote(entry.Name()))
			if present != (i < 5) {
				t.Fatalf("name %d presence=%v: %s", i, present, hint)
			}
		}
	})
	t.Run("ancestor attempts", func(t *testing.T) {
		calls := 0
		hint := discoverPathHint(
			"/a/b/c/d/e/f/g/h/file",
			func(string) (hintDirectory, error) { calls++; return nil, fs.ErrNotExist },
		)
		if calls != 6 || hint != "" {
			t.Fatalf("calls=%d hint=%q", calls, hint)
		}
	})
	t.Run("stop on permission", func(t *testing.T) {
		calls := 0
		hint := discoverPathHint(
			"/a/b/file",
			func(string) (hintDirectory, error) { calls++; return nil, fs.ErrPermission },
		)
		if calls != 1 || hint != "" {
			t.Fatalf("calls=%d hint=%q", calls, hint)
		}
	})
	for _, enumerationErr := range []error{fs.ErrPermission, io.ErrUnexpectedEOF} {
		t.Run(enumerationErr.Error(), func(t *testing.T) {
			dir := &hintTestDirectory{err: enumerationErr, t: t}
			if got := discoverPathHint(
				"/a/file",
				func(string) (hintDirectory, error) { return dir, nil },
			); got != "" ||
				!dir.closed {
				t.Fatalf("hint=%q closed=%v", got, dir.closed)
			}
		})
	}
}

func TestPathHintOriginalErrors(t *testing.T) {
	for _, original := range []error{fs.ErrPermission, errors.New("not text"), &fs.PathError{Op: "stat", Path: "missing", Err: fs.ErrPermission}} {
		if got := readPathError("missing", original); got != original {
			t.Fatalf("changed original: %v", got)
		}
	}
	original := &fs.PathError{Op: "stat", Path: "missing", Err: fs.ErrNotExist}
	got := readPathError(filepath.Join(t.TempDir(), "missing"), original)
	var pathErr *fs.PathError
	if !errors.Is(got, original) || !errors.Is(got, fs.ErrNotExist) || !errors.As(got, &pathErr) ||
		pathErr != original {
		t.Fatalf("lost cause: %v", got)
	}
	// exceeding the discovery budget must preserve the exact original failure.
	if got := readPathError("/a/b/c/d/e/f/g/h/missing", original); got != original {
		t.Fatalf("discovery failure changed original: %v", got)
	}
}
