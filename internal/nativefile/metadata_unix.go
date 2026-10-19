//go:build darwin || linux

package nativefile

import (
	"errors"
	"fmt"
	"os"
	"syscall"

	"golang.org/x/sys/unix"
)

func identity(info os.FileInfo) string {
	st := info.Sys().(*syscall.Stat_t)
	return fmt.Sprintf("%d:%d:%d:%d:%d", st.Dev, st.Ino, st.Uid, st.Gid, info.Mode())
}

func metadata(f *os.File) error {
	info, err := f.Stat()
	if err != nil {
		return err
	}
	st := info.Sys().(*syscall.Stat_t)
	if st.Nlink != 1 || st.Uid != uint32(os.Geteuid()) {
		return errors.New("hard-linked files or files owned by another user cannot be edited")
	}
	size, err := unix.Flistxattr(int(f.Fd()), nil)
	if err != nil {
		return fmt.Errorf("cannot verify file metadata: %w", err)
	}
	if size != 0 {
		return errors.New("files with extended attributes or ACLs cannot be edited")
	}
	return extraMetadata(f, st)
}

func ownership(f *os.File, info os.FileInfo) error {
	st := info.Sys().(*syscall.Stat_t)
	if err := f.Chown(int(st.Uid), int(st.Gid)); err != nil {
		return fmt.Errorf("cannot preserve file ownership: %w", err)
	}
	return metadata(f)
}
