//go:build darwin || linux

package nativefile

import (
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"unicode/utf8"

	"golang.org/x/sys/unix"
)

const (
	scanLimit  = 8192
	entryLimit = 4096
)

// List traverses only pinned directory descriptors and never follows entry
// links. Unless deferGit, entries carry their git status, which can take
// seconds in a large repository.
func List(cwd, path string, deferGit bool) (DirectoryListing, error) {
	result := DirectoryListing{Path: path, Entries: []FileEntry{}, GitDeferred: deferGit}
	dir, err := openDirectory(cwd, path)
	if err != nil {
		return result, err
	}
	defer func() { _ = dir.Close() }()
	names, err := dir.Readdirnames(scanLimit + 1)
	if err != nil && err != io.EOF {
		return result, err
	}
	if len(names) > scanLimit {
		result.Truncated = true
		names = names[:scanLimit]
	}
	for _, name := range names {
		entry, ok := listEntry(int(dir.Fd()), name)
		if ok {
			result.Entries = append(result.Entries, entry)
		}
	}
	sort.Slice(result.Entries, func(i, j int) bool {
		return entryLess(result.Entries[i], result.Entries[j])
	})
	if len(result.Entries) > entryLimit {
		result.Truncated = true
		result.Entries = result.Entries[:entryLimit]
	}
	if !deferGit {
		decorateGit(dir, filepath.Join(cwd, path), result.Entries)
	}
	return result, nil
}

// Status reports the git status of the names in one directory, reached
// through the same pinned traversal as List.
func Status(cwd, path string) (DirectoryStatus, error) {
	result := DirectoryStatus{Path: path, Entries: map[string]string{}}
	dir, err := openDirectory(cwd, path)
	if err != nil {
		return result, err
	}
	defer func() { _ = dir.Close() }()
	if statuses := gitStatuses(dir, filepath.Join(cwd, path)); statuses != nil {
		result.Entries = statuses
	}
	return result, nil
}

func openDirectory(cwd, path string) (*os.File, error) {
	if path == "" {
		return openDir(cwd, nil)
	}
	if err := validPath(path); err != nil {
		return nil, err
	}
	return openDir(cwd, strings.Split(path, "/"))
}

func listEntry(fd int, name string) (FileEntry, bool) {
	if !utf8.ValidString(name) || strings.EqualFold(name, ".git") ||
		strings.HasPrefix(name, tempPrefix) {
		return FileEntry{}, false
	}
	var stat unix.Stat_t
	if unix.Fstatat(fd, name, &stat, unix.AT_SYMLINK_NOFOLLOW) != nil {
		return FileEntry{}, false
	}
	kind := stat.Mode & unix.S_IFMT
	if kind != unix.S_IFDIR && kind != unix.S_IFREG {
		return FileEntry{}, false
	}
	return FileEntry{Name: name, Directory: kind == unix.S_IFDIR}, true
}

func entryLess(a, b FileEntry) bool {
	if a.Directory != b.Directory {
		return a.Directory
	}
	lowerA, lowerB := strings.ToLower(a.Name), strings.ToLower(b.Name)
	if lowerA != lowerB {
		return lowerA < lowerB
	}
	return a.Name < b.Name
}
