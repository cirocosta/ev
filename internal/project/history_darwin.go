package project

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"

	"golang.org/x/sys/unix"
)

func cloneHistory(ctx context.Context, cache, stage string) error {
	admin := filepath.Join(stage, ".git")
	if err := os.Mkdir(admin, 0o700); err != nil {
		return err
	}
	objects := filepath.Join(admin, "objects")
	if err := os.Mkdir(objects, 0o700); err != nil {
		return err
	}
	source, err := os.OpenFile(
		filepath.Join(cache, "objects"),
		unix.O_RDONLY|unix.O_DIRECTORY|unix.O_NOFOLLOW,
		0,
	)
	if err != nil {
		return err
	}
	defer func() { _ = source.Close() }()
	dest, err := os.OpenFile(objects, unix.O_RDONLY|unix.O_DIRECTORY|unix.O_NOFOLLOW, 0)
	if err != nil {
		return err
	}
	defer func() { _ = dest.Close() }()
	if err := copyObjectDirectory(ctx, source, dest, cloneObject); err != nil {
		return fmt.Errorf("copy Git history failed; retry workspace creation: %w", err)
	}
	// copy no acquisition configuration, hooks or refs. git init only adds
	// private administration around the complete, independently owned store.
	_, err = fixedGit(ctx, stage, "init", "--quiet", "--object-format=sha1", "--template=")
	return err
}

// directory descriptors keep traversal from following swapped parent links.
// the cache lock excludes ev's fetches, not arbitrary same-user writes.
func copyObjectDirectory(
	ctx context.Context,
	source, dest *os.File,
	clone func(*os.File, *os.File, string) error,
) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	entries, err := source.ReadDir(-1)
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if err := ctx.Err(); err != nil {
			return err
		}
		if err := copyObjectEntry(ctx, source, dest, entry.Name(), clone); err != nil {
			return fmt.Errorf("object entry %q: %w", entry.Name(), err)
		}
	}
	return ctx.Err()
}

func openObjectAt(dir *os.File, name string) (*os.File, error) {
	fd, err := unix.Openat(
		int(dir.Fd()),
		name,
		unix.O_RDONLY|unix.O_NOFOLLOW|unix.O_NONBLOCK|unix.O_CLOEXEC,
		0,
	)
	if err != nil {
		return nil, err
	}
	return os.NewFile(uintptr(fd), name), nil
}

func copyObjectEntry(
	ctx context.Context,
	source, dest *os.File,
	name string,
	clone func(*os.File, *os.File, string) error,
) error {
	file, err := openObjectAt(source, name)
	if err != nil {
		return err
	}
	defer func() { _ = file.Close() }()
	info, err := file.Stat()
	if err != nil {
		return err
	}
	if info.IsDir() {
		return copyObjectSubdirectory(ctx, file, dest, name, clone)
	}
	if !info.Mode().IsRegular() {
		return errors.New("nonregular Git object")
	}
	return copyObjectFile(ctx, file, dest, name, clone)
}

func copyObjectSubdirectory(
	ctx context.Context,
	source, dest *os.File,
	name string,
	clone func(*os.File, *os.File, string) error,
) error {
	if err := unix.Mkdirat(int(dest.Fd()), name, 0o700); err != nil {
		return err
	}
	dir, err := openObjectAt(dest, name)
	if err != nil {
		return err
	}
	defer func() { _ = dir.Close() }()
	return copyObjectDirectory(ctx, source, dir, clone)
}

func cloneObject(source, dest *os.File, name string) error {
	return unix.Fclonefileat(int(source.Fd()), int(dest.Fd()), name, unix.CLONE_NOOWNERCOPY)
}

func copyObjectFile(
	ctx context.Context,
	source, dest *os.File,
	name string,
	clone func(*os.File, *os.File, string) error,
) error {
	err := clone(source, dest, name)
	if err == nil {
		return privateObject(dest, name)
	}
	if !errors.Is(err, unix.ENOTSUP) && !errors.Is(err, unix.EXDEV) &&
		!errors.Is(err, unix.ENOSYS) {
		return err
	}
	// unsupported filesystems still get independent bytes, never hardlinks.
	fd, err := unix.Openat(
		int(dest.Fd()),
		name,
		unix.O_WRONLY|unix.O_CREAT|unix.O_EXCL|unix.O_CLOEXEC,
		0o600,
	)
	if err != nil {
		return err
	}
	file := os.NewFile(uintptr(fd), name)
	_, err = io.Copy(file, objectReader{ctx, source})
	return errors.Join(err, file.Close())
}

// objects need no inherited executable bits or append/immutable flags.
// keep other flags, including compression, to avoid rewriting cloned data.
func privateObject(dir *os.File, name string) error {
	file, err := openObjectAt(dir, name)
	if err != nil {
		return err
	}
	defer func() { _ = file.Close() }()
	var stat unix.Stat_t
	if err := unix.Fstat(int(file.Fd()), &stat); err != nil {
		return err
	}
	flags := stat.Flags &^ uint32(unix.UF_IMMUTABLE|unix.UF_APPEND|unix.SF_IMMUTABLE|unix.SF_APPEND)
	if flags != stat.Flags {
		if err := unix.Fchflags(int(file.Fd()), int(flags)); err != nil {
			return err
		}
	}
	return file.Chmod(0o600)
}

type objectReader struct {
	ctx context.Context
	io.Reader
}

func (r objectReader) Read(buf []byte) (int, error) {
	if err := r.ctx.Err(); err != nil {
		return 0, err
	}
	return r.Reader.Read(buf)
}
