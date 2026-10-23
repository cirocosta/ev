// Package microvm owns one Firecracker process and its attached disk handles.
// Callers own durable machine intent, image preparation and guest readiness.
package microvm

import (
	"encoding/hex"
	"errors"
	"os"
	"path/filepath"
)

// Version is the verified Firecracker API and inherited-descriptor contract.
const Version = "1.17.0"

var (
	// ErrUnsupported means this host cannot run the concrete Linux amd64 backend.
	ErrUnsupported = errors.New("microVM workers require Linux amd64 with KVM")
	// ErrDiskBusy means another process still owns a writable disk.
	ErrDiskBusy = errors.New(
		"microVM disk is in use; stop its owner before starting another worker",
	)
)

// Config supplies existing, prepared files. Start never downloads assets,
// creates disks, configures host networking or substitutes missing storage.
// All paths and their parent directories must be controlled by the operator.
type Config struct {
	// ID identifies this runtime incarnation, not the reusable machine name.
	ID         string
	Executable string
	Kernel     string
	RootDisk   string
	DataDisk   string
	// RuntimeDir must be recorded by the caller before Start and must not
	// exist. This lets recovery find an incarnation even if Start never returns.
	RuntimeDir string
	CPUs       int
	MemoryMiB  int
	// Log is a caller-owned file, not a pipe that could block process reaping.
	// Nil discards serial and VMM output. Close never closes this file.
	Log *os.File
}

func (c Config) check() error {
	id, err := hex.DecodeString(c.ID)
	if err != nil || len(id) != 16 || hex.EncodeToString(id) != c.ID {
		return errors.New("microVM incarnation must be 32 lowercase hexadecimal characters")
	}
	if c.CPUs < 1 || c.CPUs > 32 || c.MemoryMiB < 128 || c.MemoryMiB > 65536 {
		return errors.New("microVM requires 1-32 CPUs and 128-65536 MiB of memory")
	}
	for _, path := range []string{c.Executable, c.Kernel, c.RootDisk, c.DataDisk, c.RuntimeDir} {
		if !filepath.IsAbs(path) || filepath.Clean(path) != path {
			return errors.New("microVM paths must be absolute and clean")
		}
	}
	return nil
}
