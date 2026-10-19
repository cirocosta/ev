//go:build linux

package project

import "golang.org/x/sys/unix"

func cloneRegular(src, dst *unixDir, name string) (bool, error) { return false, nil }
func publishDirectory(from, to string) error {
	return unix.Renameat2(unix.AT_FDCWD, from, unix.AT_FDCWD, to, unix.RENAME_NOREPLACE)
}
