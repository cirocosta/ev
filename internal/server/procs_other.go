//go:build !linux && !darwin

package server

import (
	"context"
	"errors"
)

// readProcs reports nothing on systems without a reader.
func readProcs(context.Context) ([]proc, error) {
	return nil, errors.New("no process table on this system")
}
