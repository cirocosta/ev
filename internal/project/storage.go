package project

import (
	"bufio"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"
)

// syncDirectory makes the entries of a directory durable. Like the files
// it syncs, it uses fsync, not a full device flush.
func syncDirectory(path string) error {
	return syncPath(path)
}

func syncPath(path string) error {
	f, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }()
	return syscall.Fsync(int(f.Fd()))
}

// syncTree makes a staged tree durable before it is published. Symlinks
// are synced as entries of their directory, never followed.
func syncTree(root string) error {
	return filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if !d.IsDir() && !d.Type().IsRegular() {
			return nil
		}
		return syncPath(path)
	})
}

func (p *Provisioner) barrier(phase string) error {
	if p.checkpoint != nil {
		return p.checkpoint(phase)
	}
	return nil
}

// freshStage creates an empty staging directory at path. A leftover one
// is what an interrupted build left, since callers hold its lock: set it
// aside, never adopt or delete it, and start over.
func freshStage(path string) error {
	err := os.Mkdir(path, 0o700)
	if os.IsExist(err) {
		aside := path + ".abandoned-" + strconv.FormatInt(time.Now().UnixNano(), 36)
		if err := os.Rename(path, aside); err != nil {
			return fmt.Errorf("set aside an interrupted managed stage: %w", err)
		}
		err = os.Mkdir(path, 0o700)
	}
	if err != nil {
		return fmt.Errorf("managed staging is unavailable: %w", err)
	}
	return nil
}

// publish makes a complete stage durable and renames it to dest, which
// must not exist: publication never replaces anything.
func (p *Provisioner) publish(stage, dest string) error {
	if err := syncTree(stage); err != nil {
		return err
	}
	if err := p.barrier("built"); err != nil {
		return err
	}
	if err := renameNoReplace(stage, dest); err != nil {
		return err
	}
	if err := p.barrier("published"); err != nil {
		return err
	}
	if err := syncDirectory(filepath.Dir(stage)); err != nil {
		return err
	}
	return syncDirectory(filepath.Dir(dest))
}

// safeAdmin refuses Git administration that shares or hides history:
// linked administration, alternates, grafts, replacements, and shallow or
// partial clones. Its object and ref stores must be real directories.
func safeAdmin(path string) error {
	if err := adminDirectories(path); err != nil {
		return err
	}
	if err := sharedAdmin(path); err != nil {
		return err
	}
	return inspectPackedRefs(filepath.Join(path, "packed-refs"))
}

func adminDirectories(path string) error {
	for _, dir := range []string{"", "objects", "refs"} {
		if err := plainDirectory(filepath.Join(path, dir)); err != nil {
			return err
		}
	}
	for _, dir := range []string{"objects/info", "objects/pack"} {
		if err := plainDirectory(filepath.Join(path, dir)); err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	return nil
}

var errSharedAdmin = errors.New("shared or partial Git administration is unsupported")

func sharedAdmin(path string) error {
	for _, name := range []string{"commondir", "gitdir", "shallow", "info/grafts", "objects/info/alternates", "objects/info/http-alternates", "refs/replace"} {
		if _, err := os.Lstat(filepath.Join(path, name)); err == nil {
			return errSharedAdmin
		} else if !os.IsNotExist(err) {
			return err
		}
	}
	packs, err := os.ReadDir(filepath.Join(path, "objects", "pack"))
	if err != nil && !os.IsNotExist(err) {
		return err
	}
	for _, pack := range packs {
		if strings.HasSuffix(pack.Name(), ".promisor") {
			return errSharedAdmin
		}
	}
	return nil
}

func inspectPackedRefs(path string) error {
	f, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }()
	if info, err := f.Stat(); err != nil || !info.Mode().IsRegular() {
		return errors.New("nonregular Git administration")
	}
	scan := bufio.NewScanner(io.LimitReader(f, 64<<20))
	for scan.Scan() {
		_, ref, found := strings.Cut(scan.Text(), " ")
		if found && strings.HasPrefix(ref, "refs/replace/") {
			return errors.New("git replacement refs are unsupported")
		}
	}
	return scan.Err()
}
