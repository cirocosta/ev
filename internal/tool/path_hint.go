package tool

import (
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strconv"
)

const (
	pathHintAncestors = 6
	pathHintEntries   = 32
	pathHintNames     = 5
	pathHintBytes     = 1024
)

type hintDirectory interface {
	ReadDir(int) ([]fs.DirEntry, error)
	Close() error
}

func readPathError(path string, original error) error {
	if !errors.Is(original, fs.ErrNotExist) {
		return original
	}
	hint := discoverPathHint(
		path,
		func(path string) (hintDirectory, error) { return os.Open(path) },
	)
	if hint == "" {
		return original
	}
	return fmt.Errorf("%w\n%s", original, hint)
}

// discovery samples one directory, never candidate contents. sorting applies
// only to the bounded sample, not to the directory's global enumeration order.
func discoverPathHint(path string, open func(string) (hintDirectory, error)) string {
	ancestor := filepath.Dir(path)
	for range pathHintAncestors {
		dir, err := open(ancestor)
		if err == nil {
			return directoryPathHint(ancestor, dir)
		}
		if !errors.Is(err, fs.ErrNotExist) {
			return ""
		}
		parent := filepath.Dir(ancestor)
		if parent == ancestor {
			break
		}
		ancestor = parent
	}
	return ""
}

func directoryPathHint(path string, dir hintDirectory) string {
	entries, err := dir.ReadDir(pathHintEntries)
	closeErr := dir.Close()
	if (err != nil && !errors.Is(err, io.EOF)) || closeErr != nil {
		return ""
	}
	return formatPathHint(path, entries)
}

func formatPathHint(path string, entries []fs.DirEntry) string {
	hint := "discovery hint: inspect ancestor " + strconv.Quote(path) + "; "
	suffix := ". Use directory discovery to choose a path; no file was substituted."
	if len(hint)+len("no entries")+len(suffix) > pathHintBytes {
		return ""
	}
	names := make([]string, 0, len(entries))
	for _, entry := range entries {
		names = append(names, entry.Name())
	}
	sort.Strings(names)
	if len(names) == 0 {
		return hint + "no entries" + suffix
	}
	hint += "sample entries (sorted bounded sample): "
	shown := 0
	for _, name := range names[:min(len(names), pathHintNames)] {
		quoted := strconv.Quote(name)
		separator := ""
		if shown > 0 {
			separator = ", "
		}
		if len(hint)+len(separator)+len(quoted)+len(suffix) > pathHintBytes {
			break
		}
		hint += separator + quoted
		shown++
	}
	if shown == 0 {
		hint += "[names omitted to keep hint bounded]"
	}
	if len(hint)+len(suffix) > pathHintBytes {
		return ""
	}
	return hint + suffix
}
