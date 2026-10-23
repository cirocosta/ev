//go:build !darwin

package computer

import "fmt"

func newBackend() (backend, error) {
	return nil, fmt.Errorf(
		"computer control is supported only on macOS; run ev on a macOS GUI session",
	)
}
