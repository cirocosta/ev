package server

import (
	"testing"
	"time"
)

func BenchmarkProcStat(b *testing.B) {
	stat := []byte(
		"4242 (sleep (x) 1) S 4200 4200 4200 0 -1 4194304 90 0 0 0 123 7 0 0 20 0 1 0 100 4096 24 18446744073709551615 4194304 4194304 140731469109184 0 0 0 0 0 0 0 0 0 17 2 0 0 0 0 0 0 0 0 0 0 0 0\n",
	)
	b.ReportAllocs()
	for b.Loop() {
		if _, err := parseProcStat(stat, 10*time.Millisecond, 4096); err != nil {
			b.Fatal(err)
		}
	}
}
