package nativefile

import (
	"errors"
	"fmt"
	"os"
	"runtime"
	"sync"
	"syscall"

	"github.com/ebitengine/purego"
)

var aclAPI struct {
	once  sync.Once
	err   error
	get   func(int32, int32) uintptr
	entry func(uintptr, int32, *uintptr) int32
	free  func(uintptr) int32
	errno func() *int32
}

func loadACL() {
	lib, err := purego.Dlopen("/usr/lib/libSystem.B.dylib", purego.RTLD_NOW|purego.RTLD_LOCAL)
	if err != nil {
		aclAPI.err = err
		return
	}
	purego.RegisterLibFunc(&aclAPI.get, lib, "acl_get_fd_np")
	purego.RegisterLibFunc(&aclAPI.entry, lib, "acl_get_entry")
	purego.RegisterLibFunc(&aclAPI.free, lib, "acl_free")
	purego.RegisterLibFunc(&aclAPI.errno, lib, "__error")
}

func extraMetadata(f *os.File, st *syscall.Stat_t) error {
	if st.Flags != 0 {
		return errors.New("files with BSD flags cannot be edited")
	}
	aclAPI.once.Do(loadACL)
	if aclAPI.err != nil {
		return aclAPI.err
	}
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	acl := aclAPI.get(int32(f.Fd()), 0x100)
	if acl == 0 {
		errno := syscall.Errno(*aclAPI.errno())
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
