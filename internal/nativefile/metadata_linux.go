package nativefile

import (
	"errors"
	"os"
	"syscall"

	"golang.org/x/sys/unix"
)

func extraMetadata(f *os.File, _ *syscall.Stat_t) error {
	flags, err := unix.IoctlGetInt(int(f.Fd()), unix.FS_IOC_GETFLAGS)
	if err != nil {
		return errors.New("cannot verify file flags on this filesystem")
	}
	// extents is an allocation detail, not metadata that a replacement loses.
	if flags & ^0x80000 != 0 {
		return errors.New("files with special filesystem flags cannot be edited")
	}
	return nil
}
