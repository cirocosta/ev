package server

import "testing"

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

func TestReadMachine(t *testing.T) {
	m := readMachine()
	if m.memTotal == 0 || m.memAvailable != 0 || m.load1 < 0 {
		t.Fatalf("machine = %+v", m)
	}
}
