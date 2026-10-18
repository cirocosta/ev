package server

import (
	"context"
	"os/exec"
)

// readProcs runs ps once; macOS has no /proc, and ps is cheaper to keep
// right than kern.proc structures without cgo.
func readProcs(ctx context.Context) ([]proc, error) {
	out, err := exec.CommandContext(ctx, "ps", "-axo", "pid=,pgid=,rss=,time=").Output()
	if err != nil {
		return nil, err
	}
	return parsePS(out), nil
}
