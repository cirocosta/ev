package server

import (
	"encoding/binary"
	"errors"
	"time"

	"golang.org/x/sys/unix"
)

// readMachine asks sysctl; a fact it cannot read stays zero.
func readMachine() machine {
	var m machine
	if b, err := unix.SysctlRaw("vm.loadavg"); err == nil {
		m.load1, _ = decodeLoadavg(b)
	}
	if total, err := unix.SysctlUint64("hw.memsize"); err == nil {
		m.memTotal = total
		if level, err := unix.SysctlUint32("kern.memorystatus_level"); err == nil {
			m.memAvailable = available(total, level)
		}
	}
	if boot, err := unix.SysctlTimeval("kern.boottime"); err == nil {
		m.uptime = uptimeSince(time.Unix(boot.Unix()), time.Now())
	}
	return m
}

// available estimates the memory that can be used without swapping from
// the kernel's memory status level: the percentage of memory available,
// which the memory pressure that Activity Monitor shows is built on.
// macOS has no MemAvailable, and summing page counts needs host_statistics64,
// which is not reachable without cgo.
func available(total uint64, level uint32) uint64 {
	if level > 100 {
		return 0
	}
	return total / 100 * uint64(level)
}

// uptimeSince returns the whole seconds from boot to now.
func uptimeSince(boot, now time.Time) int64 {
	if boot.IsZero() || boot.After(now) {
		return 0
	}
	return int64(now.Sub(boot) / time.Second)
}

// decodeLoadavg returns the 1-minute load of a struct loadavg:
// uint32 ldavg[3], 4 bytes of padding, then long fscale. Both darwin
// architectures are little-endian.
func decodeLoadavg(b []byte) (float64, error) {
	if len(b) < 24 {
		return 0, errors.New("short loadavg")
	}
	scale := binary.LittleEndian.Uint64(b[16:24])
	if scale == 0 {
		return 0, errors.New("zero loadavg scale")
	}
	return float64(binary.LittleEndian.Uint32(b[0:4])) / float64(scale), nil
}
