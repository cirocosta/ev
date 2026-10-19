//go:build darwin || linux

package nativefile

import (
	"errors"
	"fmt"
	"os"
	"strings"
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
	names, err := xattrs(f)
	if err != nil {
		return fmt.Errorf("cannot verify file metadata: %w", err)
	}
	for _, name := range names {
		if !systemXattrs[name] {
			return errors.New("files with extended attributes or ACLs cannot be edited")
		}
	}
	return extraMetadata(f, st)
}

// systemXattrs are attributes the system manages and puts back on files
// a process writes, so a save that drops them loses nothing. macOS marks
// most files with com.apple.provenance.
var systemXattrs = map[string]bool{"com.apple.provenance": true}

// xattrs lists the names of f's extended attributes.
func xattrs(f *os.File) ([]string, error) {
	size, err := unix.Flistxattr(int(f.Fd()), nil)
	if err != nil || size == 0 {
		return nil, err
	}
	buf := make([]byte, size)
	size, err = unix.Flistxattr(int(f.Fd()), buf)
	if err != nil {
		return nil, err
	}
	var names []string
	for name := range strings.SplitSeq(string(buf[:size]), "\x00") {
		if name != "" {
			names = append(names, name)
		}
	}
	return names, nil
}

func ownership(f *os.File, info os.FileInfo) error {
	st := info.Sys().(*syscall.Stat_t)
	if err := f.Chown(int(st.Uid), int(st.Gid)); err != nil {
		return fmt.Errorf("cannot preserve file ownership: %w", err)
	}
	return metadata(f)
}
