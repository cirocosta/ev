package server

import (
	"testing"
	"time"
)

func TestDecodeLoadavg(t *testing.T) {
	// ldavg {2668, 2933, 3482}, padding, fscale 2048, as read on a Mac.
	b := []byte{108, 10, 0, 0, 117, 11, 0, 0, 154, 13, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0}
	load, err := decodeLoadavg(b)
	if err != nil || load != 2668.0/2048 {
		t.Fatalf("load = %v, %v", load, err)
	}
	if _, err := decodeLoadavg(b[:12]); err == nil {
		t.Fatal("short loadavg decoded")
	}
}

func TestAvailableFromLevel(t *testing.T) {
	const total = 8 << 30
	if got := available(total, 55); got != total/100*55 {
		t.Fatalf("available = %d", got)
	}
	if got := available(total, 101); got != 0 {
		t.Fatalf("a level over 100 gave %d", got)
	}
}

func TestUptimeSince(t *testing.T) {
	now := time.Unix(1_000_000, 0)
	if got := uptimeSince(now.Add(-90*time.Second-time.Millisecond), now); got != 90 {
		t.Fatalf("uptime = %d", got)
	}
	if got := uptimeSince(now.Add(time.Second), now); got != 0 {
		t.Fatalf("a boot in the future gave %d", got)
	}
}

func TestReadMachine(t *testing.T) {
	m := readMachine()
	if m.memTotal == 0 || m.memAvailable == 0 || m.memAvailable > m.memTotal ||
		m.load1 < 0 || m.uptime <= 0 {
		t.Fatalf("machine = %+v", m)
	}
}
