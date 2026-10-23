package session

import (
	"fmt"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// startup fixtures stay on the benchmark's TMPDIR filesystem.
func BenchmarkStartup(b *testing.B) {
	benchmarkStartup(b, false)
}

// include the first listing to expose work deferred until a client asks for it.
func BenchmarkStartupList(b *testing.B) {
	benchmarkStartup(b, true)
}

func benchmarkStartup(b *testing.B, list bool) {
	for _, turns := range []int{0, 1, 100} {
		b.Run(fmt.Sprintf("ordinary/turns=%d", turns), func(b *testing.B) {
			dir := b.TempDir()
			for range 30 {
				id := event.NewID()
				writeEvents(b, dir, id, longLog(id, turns, 40))
			}
			b.ReportAllocs()
			for b.Loop() {
				m, err := NewManager(Deps{Dir: dir})
				if err != nil {
					b.Fatal(err)
				}
				if list {
					infos, err := m.List()
					if err != nil || len(infos) != 30 {
						b.Fatalf("first list: %d sessions, %v", len(infos), err)
					}
				}
				if err := m.Shutdown(); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}

func BenchmarkDescribeAside(b *testing.B) {
	for _, turns := range []int{1, 100} {
		b.Run(fmt.Sprintf("turns=%d", turns), func(b *testing.B) {
			m := benchManager(b)
			id := event.NewID()
			events := longLog(id, turns, 0)
			events[0].Session.Cwd = ""
			events[0].Session.Fork = &event.Fork{Session: event.NewID(), Seq: 3}
			events[0].Session.Aside = &event.Aside{Policy: sideInstructions, RequestHash: "bench"}
			for i := range events {
				if msg := events[i].Message; msg != nil {
					msg.Text = strings.Repeat("answer ", 1024)
				}
			}
			writeEvents(b, m.deps.Dir, id, events)
			b.ReportAllocs()
			for b.Loop() {
				info, err := m.describe(id)
				if err != nil || info.Aside == nil || info.AsideClosing {
					b.Fatalf("describe aside: %+v, %v", info, err)
				}
			}
		})
	}
}
