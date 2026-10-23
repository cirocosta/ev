//go:build !linux || !amd64

package microvm

import "context"

// ObserveProcess refuses unsupported hosts without inspecting processes.
func ObserveProcess(int) (ProcessIdentity, error) { return ProcessIdentity{}, ErrUnsupported }

// TerminateOrphan refuses unsupported hosts without signaling processes.
func TerminateOrphan(context.Context, ProcessIdentity, RuntimeEvidence) error {
	return ErrUnsupported
}
