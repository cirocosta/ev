package microvm

import "os"

// Prepared carries verified immutable asset handles and recorded disk identity.
// The caller verifies content, ownership and executable permissions, then keeps
// these handles open and unchanged until StartPrepared returns. Launch checks
// file type and size and owns duplicates, never the originals.
type Prepared struct {
	Executable     *os.File
	ExecutableSize int64
	Kernel         *os.File
	KernelSize     int64
	Root           FileIdentity
	Data           FileIdentity
}
