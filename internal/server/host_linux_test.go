package server

import "testing"

func TestParseProc(t *testing.T) {
	load, err := parseLoadavg([]byte("0.42 0.30 0.25 2/1234 5678\n"))
	if err != nil || load != 0.42 {
		t.Fatalf("load = %v, %v", load, err)
	}
	if _, err := parseLoadavg(nil); err == nil {
		t.Fatal("empty loadavg parsed")
	}
	meminfo := "MemTotal:       32768000 kB\nMemFree:         1000 kB\n" +
		"MemAvailable:   24576000 kB\nBuffers:  12 kB\n"
	total, available := parseMeminfo([]byte(meminfo))
	if total != 32768000*1024 || available != 24576000*1024 {
		t.Fatalf("meminfo = %d %d", total, available)
	}
	uptime, err := parseUptime([]byte("350735.47 234388.90\n"))
	if err != nil || uptime != 350735 {
		t.Fatalf("uptime = %v, %v", uptime, err)
	}
	if _, err := parseUptime(nil); err == nil {
		t.Fatal("empty uptime parsed")
	}
}

func TestReadMachine(t *testing.T) {
	m := readMachine()
	if m.memTotal == 0 || m.memAvailable == 0 || m.load1 < 0 || m.uptime <= 0 {
		t.Fatalf("machine = %+v", m)
	}
}
