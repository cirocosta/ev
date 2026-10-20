package nativefile

import (
	"errors"
	"fmt"
	"os"
	"sync"
	"syscall"

	"github.com/ebitengine/purego"
)

var aclAPI struct {
	once sync.Once
	err  error
	// get is called through SyscallN, which reads errno right after the
	// call returns; a later __error call could see errno that a signal
	// handler overwrote in between.
	get   uintptr
	entry func(uintptr, int32, *uintptr) int32
	free  func(uintptr) int32
}

func loadACL() {
	lib, err := purego.Dlopen("/usr/lib/libSystem.B.dylib", purego.RTLD_NOW|purego.RTLD_LOCAL)
	if err != nil {
		aclAPI.err = err
		return
	}
	aclAPI.get, aclAPI.err = purego.Dlsym(lib, "acl_get_fd_np")
	if aclAPI.err != nil {
		return
	}
	purego.RegisterLibFunc(&aclAPI.entry, lib, "acl_get_entry")
	purego.RegisterLibFunc(&aclAPI.free, lib, "acl_free")
}

func extraMetadata(f *os.File, st *syscall.Stat_t) error {
	if st.Flags != 0 {
		return errors.New("files with BSD flags cannot be edited")
	}
	aclAPI.once.Do(loadACL)
	if aclAPI.err != nil {
		return aclAPI.err
	}
	acl, errno := getACL(int32(f.Fd()))
	if acl == 0 {
		if errno == syscall.ENOENT {
			return nil
		}
		return fmt.Errorf("cannot verify the file ACL: %w", errno)
	}
	defer aclAPI.free(acl)
	var entry uintptr
	if aclAPI.entry(acl, 0, &entry) == 0 {
		return errors.New("files with ACLs cannot be edited")
	}
	return nil
}

// getACL reads the extended ACL of fd, again when a signal (such as the
// runtime's preemption) interrupts the read.
func getACL(fd int32) (uintptr, syscall.Errno) {
	for {
		acl, _, r := purego.SyscallN(aclAPI.get, uintptr(fd), 0x100)
		if acl != 0 {
			return acl, 0
		}
		// errno is a C int; the trampoline loads 64 bits on arm64.
		errno := syscall.Errno(uint32(r))
		if errno != syscall.EINTR {
			return 0, errno
		}
	}
}
