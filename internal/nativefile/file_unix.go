//go:build darwin || linux

// Package nativefile implements bounded, descriptor-rooted human file saves.
package nativefile

import (
	"crypto/rand"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"time"
	"unicode/utf8"

	"golang.org/x/sys/unix"
)

// Handle pins the parent directory for both validation and atomic replacement.
type Handle struct {
	parent     *os.File
	name, path string
}

// Open pins a safe relative path beneath the canonical session directory.
func Open(cwd, path string) (*Handle, error) {
	if err := validPath(path); err != nil {
		return nil, err
	}
	parts := strings.Split(path, "/")
	parent, err := openDir(cwd, parts[:len(parts)-1])
	if err != nil {
		return nil, err
	}
	return &Handle{parent: parent, name: parts[len(parts)-1], path: path}, nil
}

// openDir opens the canonical cwd, then each of parts beneath it by
// descriptor, refusing a link at every step.
func openDir(cwd string, parts []string) (*os.File, error) {
	canonical, err := filepath.EvalSymlinks(cwd)
	if err != nil {
		return nil, err
	}
	const flags = unix.O_RDONLY | unix.O_DIRECTORY | unix.O_CLOEXEC | unix.O_NOFOLLOW
	fd, err := unix.Open(canonical, flags, 0)
	if err != nil {
		return nil, err
	}
	for _, part := range parts {
		next, openErr := unix.Openat(fd, part, flags, 0)
		_ = unix.Close(fd)
		if openErr != nil {
			return nil, openErr
		}
		fd = next
	}
	return os.NewFile(uintptr(fd), canonical), nil
}

func validPath(path string) error {
	if path == "" || filepath.IsAbs(path) || strings.ContainsRune(path, 0) ||
		strings.Contains(path, "\\") {
		return errors.New("use a safe session-relative file path")
	}
	for _, part := range strings.Split(path, "/") {
		if part == "" || part == "." || part == ".." || strings.EqualFold(part, ".git") {
			return errors.New("file paths cannot traverse links, dot components, or .git")
		}
	}
	return nil
}

// Close releases the parent directory descriptor.
func (h *Handle) Close() { _ = h.parent.Close() }

func (h *Handle) open() (*os.File, error) {
	fd, err := unix.Openat(
		int(h.parent.Fd()),
		h.name,
		unix.O_RDONLY|unix.O_NONBLOCK|unix.O_CLOEXEC|unix.O_NOFOLLOW,
		0,
	)
	if err != nil {
		return nil, err
	}
	return os.NewFile(uintptr(fd), h.name), nil
}

func inspect(f *os.File) (os.FileInfo, error) {
	info, err := f.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() || info.Size() > MaxSize ||
		info.Mode()&(os.ModeSetuid|os.ModeSetgid|os.ModeSticky) != 0 {
		return nil, errors.New("open an ordinary UTF-8 regular file of at most 1 MiB")
	}
	if err := metadata(f); err != nil {
		return nil, err
	}
	return info, nil
}

func read(f *os.File, path string) (File, error) {
	info, err := inspect(f)
	if err != nil {
		return File{}, err
	}
	data, err := io.ReadAll(io.LimitReader(f, MaxSize+1))
	if err != nil {
		return File{}, err
	}
	if len(data) > MaxSize || !utf8.Valid(data) {
		return File{}, errors.New("open UTF-8 content of at most 1 MiB")
	}
	token := fmt.Sprintf(
		"%s:%s:%x",
		identity(info),
		info.ModTime().UTC().String(),
		sha256.Sum256(data),
	)
	return File{
		Path:    path,
		Content: string(data),
		Version: fmt.Sprintf("%x", sha256.Sum256([]byte(token))),
	}, nil
}

// Read returns bounded content and its content-and-identity version.
func (h *Handle) Read() (File, error) {
	f, err := h.open()
	if err != nil {
		return File{}, err
	}
	defer func() { _ = f.Close() }()
	return read(f, h.path)
}

// Save replaces the file with want's content when want's version is
// still current, and returns the file it replaced and the one it saved.
// It reports committed once rename succeeds, even when directory sync
// fails. External writers are not locked; revalidation narrows but
// cannot remove their race.
func (h *Handle) Save(want File) (before, saved File, committed bool, err error) {
	if len(want.Content) > MaxSize || !utf8.ValidString(want.Content) {
		return before, saved, false, errors.New("save UTF-8 content of at most 1 MiB")
	}
	original, err := h.open()
	if err != nil {
		return before, saved, false, err
	}
	defer func() { _ = original.Close() }()
	before, err = read(original, h.path)
	if err != nil {
		return before, saved, false, err
	}
	if before.Version != want.Version {
		return before, saved, false, ErrConflict
	}
	h.sweep()
	temp, name, err := h.temporary(original, want.Content)
	if err != nil {
		return before, saved, false, err
	}
	defer func() { _ = temp.Close() }()
	defer func() { _ = unix.Unlinkat(int(h.parent.Fd()), name, 0) }()
	saved, err = read(temp, h.path)
	if err != nil {
		return before, File{}, false, err
	}
	now, err := h.Read()
	if err != nil || now.Version != want.Version {
		return before, File{}, false, ErrConflict
	}
	if err = unix.Renameat(int(h.parent.Fd()), name, int(h.parent.Fd()), h.name); err != nil {
		return before, File{}, false, err
	}
	return before, saved, true, h.parent.Sync()
}

// tempPrefix names the temporary file of a save; rand.Text adds 26
// base32 characters.
const tempPrefix = ".ev-edit-"

// staleTemp is the age after which a temporary file of ours is a
// leftover: a save takes milliseconds, but a crash between creating and
// renaming its file leaves it behind.
const staleTemp = time.Hour

// sweep removes this user's stale temporary files from the parent.
func (h *Handle) sweep() {
	parent := int(h.parent.Fd())
	fd, err := unix.Openat(parent, ".", unix.O_RDONLY|unix.O_DIRECTORY|unix.O_CLOEXEC, 0)
	if err != nil {
		return
	}
	dir := os.NewFile(uintptr(fd), ".")
	names, _ := dir.Readdirnames(-1)
	_ = dir.Close()
	for _, name := range names {
		if leftover(parent, name) {
			_ = unix.Unlinkat(parent, name, 0)
		}
	}
}

func leftover(parent int, name string) bool {
	random, ok := strings.CutPrefix(name, tempPrefix)
	if !ok || len(random) != 26 || strings.Trim(random, "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567") != "" {
		return false
	}
	var st unix.Stat_t
	if unix.Fstatat(parent, name, &st, unix.AT_SYMLINK_NOFOLLOW) != nil {
		return false
	}
	modified := time.Unix(st.Mtim.Unix())
	return st.Mode&unix.S_IFMT == unix.S_IFREG && int(st.Uid) == os.Getuid() &&
		time.Since(modified) > staleTemp
}

func (h *Handle) temporary(original *os.File, content string) (*os.File, string, error) {
	name := tempPrefix + rand.Text()
	fd, err := unix.Openat(
		int(h.parent.Fd()),
		name,
		unix.O_RDWR|unix.O_CREAT|unix.O_EXCL|unix.O_NOFOLLOW|unix.O_CLOEXEC,
		0o600,
	)
	if err != nil {
		return nil, "", err
	}
	f := os.NewFile(uintptr(fd), name)
	err = prepare(f, original, content)
	if err != nil {
		_ = f.Close()
		_ = unix.Unlinkat(int(h.parent.Fd()), name, 0)
		return nil, "", err
	}
	return f, name, nil
}

func prepare(f, original *os.File, content string) error {
	info, err := inspect(original)
	if err != nil {
		return err
	}
	if err = ownership(f, info); err != nil {
		return err
	}
	if err = f.Chmod(info.Mode().Perm()); err != nil {
		return err
	}
	if _, err = f.WriteString(content); err != nil {
		return err
	}
	if err = f.Sync(); err != nil {
		return err
	}
	_, err = f.Seek(0, io.SeekStart)
	return err
}
