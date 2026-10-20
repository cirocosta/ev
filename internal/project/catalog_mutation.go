package project

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"syscall"
	"time"
)

// ErrCatalogConflict means the named definition changed since the caller read it.
var ErrCatalogConflict = errors.New("project changed; reload the catalog and retry")

const maxCatalogSize = 4 << 20

// Mutate changes only the projects map. A nil previous creates; a nil next removes.
// Cooperating processes serialize on a stable sibling lock, never the replaced inode.
func Mutate(ctx context.Context, path, alias string, next, previous *Definition) error {
	if err := ValidateMutation(alias, next, previous); err != nil {
		return err
	}
	root, err := os.OpenRoot(filepath.Dir(path))
	if err != nil {
		return err
	}
	defer func() { _ = root.Close() }()
	name := filepath.Base(path)
	lock, err := catalogLock(ctx, root, name+".lock")
	if err != nil {
		return err
	}
	defer func() { _ = lock.Close() }()
	return mutateCatalog(ctx, root, name, alias, next, previous)
}

func mutateCatalog(
	ctx context.Context,
	root *os.Root,
	name, alias string,
	next, previous *Definition,
) error {
	settings, catalog, err := readCatalogSettings(root, name)
	if err != nil {
		return err
	}
	current, exists := catalog[alias]
	if previous == nil && exists || previous != nil && (!exists || current != *previous) {
		return ErrCatalogConflict
	}
	if next == nil {
		delete(catalog, alias)
	} else {
		catalog[alias] = *next
	}
	raw, err := json.Marshal(catalog)
	if err != nil {
		return err
	}
	settings["projects"] = raw
	// indented, as people write the file by hand.
	data, err := json.MarshalIndent(settings, "", "  ")
	if err != nil {
		return err
	}
	if len(data) > maxCatalogSize {
		return errors.New("settings exceed 4 MiB; reduce the project catalog")
	}
	return replaceCatalog(ctx, root, name, append(data, '\n'))
}

// ValidateMutation checks aliases, target syntax and bounded fields without disk access.
func ValidateMutation(alias string, next, previous *Definition) error {
	if next == nil && previous == nil {
		return errors.New("removal requires the previous definition")
	}
	for _, d := range []*Definition{next, previous} {
		if d == nil {
			continue
		}
		if len(d.Repository) > 8192 || len(d.BaseBranch) > 1024 {
			return errors.New("project repository or branch exceeds its size limit")
		}
		if err := d.Validate(alias); err != nil {
			return err
		}
	}
	return nil
}

func catalogFile(root *os.Root, name string, flags int) (*os.File, error) {
	f, err := root.OpenFile(name, flags|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0o600)
	if err != nil {
		return nil, err
	}
	info, err := f.Stat()
	if err == nil {
		err = checkCatalogFile(info)
	}
	if err != nil {
		_ = f.Close()
		return nil, err
	}
	return f, nil
}

func checkCatalogFile(info os.FileInfo) error {
	st, ok := info.Sys().(*syscall.Stat_t)
	if !info.Mode().IsRegular() || info.Mode().Perm()&0o022 != 0 || !ok || st.Nlink != 1 ||
		int(st.Uid) != os.Getuid() {
		return errors.New(
			"settings and lock must be ordinary single-link files owned by this user, not writable by others",
		)
	}
	return nil
}

func openCatalogLock(root *os.Root, name string) (*os.File, error) {
	// concurrent nonexclusive openat creation can fail with ENOENT on Darwin.
	// create exclusively, then open the winner without creation; never retry ENOENT.
	f, err := catalogFile(root, name, os.O_CREATE|os.O_EXCL|os.O_RDWR)
	if errors.Is(err, os.ErrExist) {
		return catalogFile(root, name, os.O_RDWR)
	}
	return f, err
}

func catalogLock(ctx context.Context, root *os.Root, name string) (*os.File, error) {
	f, err := openCatalogLock(root, name)
	if err != nil {
		return nil, err
	}
	for {
		if err := ctx.Err(); err != nil {
			_ = f.Close()
			return nil, err
		}
		err := syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB)
		if err == nil {
			return f, nil
		}
		if !errors.Is(err, syscall.EWOULDBLOCK) {
			_ = f.Close()
			return nil, err
		}
		select {
		case <-ctx.Done():
			_ = f.Close()
			return nil, ctx.Err()
		case <-time.After(20 * time.Millisecond):
		}
	}
}

func readCatalogSettings(
	root *os.Root,
	name string,
) (map[string]json.RawMessage, map[string]Definition, error) {
	f, err := catalogFile(root, name, os.O_RDONLY)
	if errors.Is(err, os.ErrNotExist) {
		return map[string]json.RawMessage{}, map[string]Definition{}, nil
	}
	if err != nil {
		return nil, nil, err
	}
	defer func() { _ = f.Close() }()
	data, err := io.ReadAll(io.LimitReader(f, maxCatalogSize+1))
	if err != nil {
		return nil, nil, err
	}
	if len(data) > maxCatalogSize {
		return nil, nil, errors.New("settings exceed 4 MiB")
	}
	catalog, err := decode(data)
	if err != nil {
		return nil, nil, err
	}
	var settings map[string]json.RawMessage
	err = json.Unmarshal(data, &settings)
	return settings, catalog, err
}

func replaceCatalog(ctx context.Context, root *os.Root, name string, data []byte) error {
	temp := ".ev-projects-" + rand.Text()
	f, err := root.OpenFile(temp, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	defer func() { _ = root.Remove(temp) }()
	_, writeErr := f.Write(data)
	if err := errors.Join(writeErr, f.Sync(), f.Close()); err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	// recheck the destination before publication; external editors do not hold our lock.
	if current, err := catalogFile(root, name, os.O_RDONLY); err == nil {
		_ = current.Close()
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	if err := root.Rename(temp, name); err != nil {
		return err
	}
	dir, err := root.Open(".")
	if err != nil {
		return err
	}
	return errors.Join(dir.Sync(), dir.Close())
}

// DecodeMutationJSON rejects duplicate keys, unknown fields, and trailing data.
func DecodeMutationJSON(data []byte, target any) error {
	if err := uniqueJSON(data); err != nil {
		return err
	}
	decoder := json.NewDecoder(bytes.NewReader(data))
	decoder.DisallowUnknownFields()
	return decoder.Decode(target)
}
