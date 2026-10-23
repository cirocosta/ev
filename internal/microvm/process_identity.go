package microvm

// FileIdentity pins a regular backing file independently of its pathname.
// The caller must obtain it from verified assets or owned storage, not from
// the process it is trying to authorize.
type FileIdentity struct {
	Device uint64
	Inode  uint64
	Size   int64
}

// ProcessIdentity identifies one executable task within a host boot. An
// observed identity alone is not authority to signal or adopt that task.
type ProcessIdentity struct {
	PID        int
	BootID     string
	StartTicks uint64
	Executable FileIdentity
}

// RuntimeEvidence is durable, independently recorded launch evidence. The
// inherited root/data descriptors must still hold their exclusive file locks.
// Operator-controlled assets and directories remain a prerequisite; these
// checks do not protect against a malicious process with the same host UID.
type RuntimeEvidence struct {
	ID        string
	Directory string
	Root      FileIdentity
	Data      FileIdentity
}
