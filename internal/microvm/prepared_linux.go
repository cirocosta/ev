//go:build linux && amd64

package microvm

import (
	"errors"
	"os"

	"golang.org/x/sys/unix"
)

func openPrepared(c Config, p Prepared) ([]*os.File, error) {
	if !p.Root.valid() || !p.Data.valid() ||
		(p.Root.Device == p.Data.Device && p.Root.Inode == p.Data.Inode) {
		return nil, errors.New("prepared microVM requires distinct recorded disk identities")
	}
	files, err := openDisks(c)
	if err != nil {
		return nil, err
	}
	if err := matchPreparedDisks(files, p); err != nil {
		closeFiles(files)
		return nil, err
	}
	for _, asset := range []struct {
		file *os.File
		size int64
	}{{p.Kernel, p.KernelSize}, {p.Executable, p.ExecutableSize}} {
		file, err := duplicateAsset(asset.file, asset.size)
		if err != nil {
			closeFiles(files)
			return nil, err
		}
		files = append(files, file)
	}
	return files, nil
}

func matchPreparedDisks(files []*os.File, p Prepared) error {
	for i, expected := range []FileIdentity{p.Root, p.Data} {
		var stat unix.Stat_t
		if err := unix.Fstat(int(files[i].Fd()), &stat); err != nil {
			return err
		}
		if (FileIdentity{stat.Dev, stat.Ino, stat.Size}) != expected {
			return errors.New("prepared microVM disk identity changed; restore the retained disk")
		}
	}
	return nil
}

func duplicateAsset(source *os.File, size int64) (*os.File, error) {
	if source == nil || size <= 0 {
		return nil, errors.New("prepared microVM requires verified open asset handles and sizes")
	}
	fd, err := unix.FcntlInt(source.Fd(), unix.F_DUPFD_CLOEXEC, 0)
	if err != nil {
		return nil, err
	}
	file := os.NewFile(uintptr(fd), source.Name())
	if err := checkAssetSize(file, size); err != nil {
		_ = file.Close()
		return nil, err
	}
	return file, nil
}

func checkAssetSize(file *os.File, size int64) error {
	if err := checkFile(file, false); err != nil {
		return err
	}
	info, err := file.Stat()
	if err != nil {
		return err
	}
	if info.Size() != size {
		return errors.New("prepared microVM asset size changed; restore the verified asset")
	}
	return nil
}
