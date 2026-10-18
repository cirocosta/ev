package server

import (
	"context"
	"os"
	"strconv"
	"time"
)

// clockTick is USER_HZ, which Linux fixes at 100 for user space on every
// architecture ev runs on.
const clockTick = 10 * time.Millisecond

// readProcs reads /proc/*/stat; a process that exits meanwhile is skipped.
func readProcs(ctx context.Context) ([]proc, error) {
	entries, err := os.ReadDir("/proc")
	if err != nil {
		return nil, err
	}
	page := uint64(os.Getpagesize())
	var procs []proc
	for _, entry := range entries {
		if ctx.Err() != nil {
			return procs, ctx.Err()
		}
		if _, err := strconv.Atoi(entry.Name()); err != nil {
			continue
		}
		b, err := os.ReadFile("/proc/" + entry.Name() + "/stat")
		if err != nil {
			continue
		}
		if p, err := parseProcStat(b, clockTick, page); err == nil {
			procs = append(procs, p)
		}
	}
	return procs, nil
}
