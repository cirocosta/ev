package notify

import (
	"fmt"
	"path/filepath"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

// BenchmarkRefresh looks again at 200 sessions whose turns finished, as
// a server does when it starts.
func BenchmarkRefresh(b *testing.B) {
	c, err := New(filepath.Join(b.TempDir(), "notifications.json"))
	if err != nil {
		b.Fatal(err)
	}
	fake := &sessions{infos: make(map[string]session.Info)}
	c.Sessions = fake
	ids := make([]string, 200)
	for i := range ids {
		ids[i] = fmt.Sprintf("%032x", i)
		fake.set(endedAs(idle(ids[i], "fix the test"), "t1", event.Done, ""))
	}
	b.ReportAllocs()
	for b.Loop() {
		for _, id := range ids {
			c.Changed(id)
		}
		c.Refresh()
	}
}
