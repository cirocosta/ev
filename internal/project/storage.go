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

// syncPath makes a file, or the entries of a directory, durable with
// fsync, not a full device flush.
func syncPath(path string) error {
	f, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }()
	return syscall.Fsync(int(f.Fd()))
}

// syncWorkers bounds concurrent fsyncs: each waits on the device, and
// the device completes several at once.
const syncWorkers = 8

// syncTree makes a staged tree durable before it is published. Symlinks
// are synced as entries of their directory, never followed. Every path
// is synced, in any order, before it returns.
func syncTree(root string) error {
	paths := make(chan string, syncWorkers)
	errs := make(chan error, syncWorkers)
	for range syncWorkers {
		go func() { errs <- syncPaths(paths) }()
	}
	err := filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
		if err == nil && (d.IsDir() || d.Type().IsRegular()) {
			paths <- path
		}
		return err
	})
	close(paths)
	for range syncWorkers {
		err = errors.Join(err, <-errs)
	}
	return err
}

// syncPaths syncs paths until the first failure, then drains the rest.
func syncPaths(paths <-chan string) error {
	var err error
	for path := range paths {
		if err == nil {
			err = syncPath(path)
		}
	}
	return err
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
	if err := syncPath(filepath.Dir(stage)); err != nil {
		return err
	}
	return syncPath(filepath.Dir(dest))
}

// safeAdmin refuses Git administration that shares or hides history:
// independentAdmin's checks, plus grafts, replacements, and shallow or
// partial clones.
func safeAdmin(path string) error {
	if err := independentAdmin(path); err != nil {
		return err
	}
	if err := absent(path, "shallow", "info/grafts", "refs/replace"); err != nil {
		return err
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
	return inspectPackedRefs(filepath.Join(path, "packed-refs"))
}

// independentAdmin refuses Git administration linked to another one or
// borrowing its objects. Its object and ref stores must be real
// directories.
func independentAdmin(path string) error {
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
	return absent(
		path,
		"commondir",
		"gitdir",
		"objects/info/alternates",
		"objects/info/http-alternates",
	)
}

var errSharedAdmin = errors.New("shared or partial Git administration is unsupported")

func absent(path string, names ...string) error {
	for _, name := range names {
		if _, err := os.Lstat(filepath.Join(path, name)); err == nil {
			return errSharedAdmin
		} else if !os.IsNotExist(err) {
			return err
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
