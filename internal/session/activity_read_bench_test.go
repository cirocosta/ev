package session

import (
	"fmt"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func BenchmarkReadActivityLog(b *testing.B) {
	for _, turns := range []int{10, 100} {
		b.Run(fmt.Sprint(turns), func(b *testing.B) {
			dir := b.TempDir()
			id := event.NewID()
			writeEvents(b, dir, id, longLog(id, turns, 40))
			path := filepath.Join(dir, id+".jsonl")
			b.ReportAllocs()
			for b.Loop() {
				if _, err := readSpans(path, time.Time{}); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}
