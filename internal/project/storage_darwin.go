//go:build darwin

package project

import (
	"errors"

	"golang.org/x/sys/unix"
)

func cloneRegular(src, dst *unixDir, name string) (bool, error) {
	err := unix.Clonefileat(src.fd, name, dst.fd, name, unix.CLONE_NOFOLLOW|unix.CLONE_NOOWNERCOPY)
	if err == nil {
		return true, nil
	}
	if errors.Is(err, unix.ENOTSUP) || errors.Is(err, unix.EXDEV) || errors.Is(err, unix.ENOSYS) {
		return false, nil
	}
	return false, err
}

func publishDirectory(from, to string) error { return unix.RenamexNp(from, to, unix.RENAME_EXCL) }
