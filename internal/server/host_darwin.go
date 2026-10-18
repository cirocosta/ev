package server

import (
	"encoding/binary"
	"errors"

	"golang.org/x/sys/unix"
)

// readMachine asks sysctl; a fact it cannot read stays zero. macOS has no
// cheap equivalent of MemAvailable, so it stays zero.
func readMachine() machine {
	var m machine
	if b, err := unix.SysctlRaw("vm.loadavg"); err == nil {
		m.load1, _ = decodeLoadavg(b)
	}
	if total, err := unix.SysctlUint64("hw.memsize"); err == nil {
		m.memTotal = total
	}
	return m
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
