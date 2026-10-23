package server

import (
	"strings"
	"testing"
)

func BenchmarkMachineFacts(b *testing.B) {
	load := []byte("0.42 0.30 0.25 2/1234 5678\n")
	uptime := []byte("350735.47 234388.90\n")
	mem := []byte(
		"MemTotal:       32768000 kB\nMemAvailable:   24576000 kB\n" + strings.Repeat(
			"Other: 123456 kB\n",
			50,
		),
	)
	b.ReportAllocs()
	for b.Loop() {
		_, _ = parseLoadavg(load)
		_, _ = parseUptime(uptime)
		_, _ = parseMeminfo(mem)
	}
}
