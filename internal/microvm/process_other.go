//go:build !linux || !amd64

package microvm

import "context"

// Start refuses unsupported hosts without creating resources.
func Start(context.Context, Config) (*Runtime, error) { return nil, ErrUnsupported }

func (r *Runtime) exitError() error { return r.waitErr }
