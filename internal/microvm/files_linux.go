//go:build linux && amd64

package microvm

import (
	"errors"
	"fmt"
	"os"

	"golang.org/x/sys/unix"
)

// openFiles pins the actual inodes passed to Firecracker, with writable disk
// locks inherited on the same open file descriptions. Never call LOCK_UN:
// that would unlock the child's live writer after supervisor death.
func openFiles(c Config) ([]*os.File, error) {
	files, err := openDisks(c)
	if err != nil {
		return nil, err
	}
	for _, path := range []string{c.Kernel, c.Executable} {
		file, err := openRegular(path, false)
		if err != nil {
			closeFiles(files)
			return nil, err
		}
		files = append(files, file)
	}
	return files, nil
}

func openDisks(c Config) ([]*os.File, error) {
	var files []*os.File
	for _, path := range []string{c.RootDisk, c.DataDisk} {
		file, err := openRegular(path, true)
		if err != nil {
			closeFiles(files)
			return nil, err
		}
		files = append(files, file)
	}
	return files, nil
}

func openRegular(path string, writable bool) (*os.File, error) {
	flags := os.O_RDONLY
	if writable {
		flags = os.O_RDWR
	}
	file, err := os.OpenFile(path, flags|unix.O_NOFOLLOW|unix.O_NONBLOCK, 0)
	if err != nil {
		return nil, fmt.Errorf("open prepared microVM file: %w", err)
	}
	if err := checkFile(file, writable); err != nil {
		_ = file.Close()
		return nil, fmt.Errorf("microVM file %s: %w", path, err)
	}
	return file, nil
}

func checkFile(file *os.File, writable bool) error {
	info, err := file.Stat()
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() || info.Size() == 0 {
		return errors.New("expected a nonempty regular file; prepare or restore the image first")
	}
	if !writable {
		return nil
	}
	if err := unix.Flock(int(file.Fd()), unix.LOCK_EX|unix.LOCK_NB); err != nil {
		if errors.Is(err, unix.EWOULDBLOCK) {
			return ErrDiskBusy
		}
		return err
	}
	return nil
}

func closeFiles(files []*os.File) {
	for _, file := range files {
		_ = file.Close()
	}
}
