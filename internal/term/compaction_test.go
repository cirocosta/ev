package term

import (
	"bytes"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func TestCompactionProgressAndActionableFailure(t *testing.T) {
	var out bytes.Buffer
	v := NewView(&out, ViewOptions{})
	for _, e := range []event.Event{
		{Type: event.TypeStatus, Status: &event.Status{Activity: "compacting", Compaction: &event.CompactionProgress{Started: time.Now(), Attempt: 2, Phase: "retrying", Error: "temporary"}}},
		{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{Status: event.Failed, Reason: event.ReasonCompaction, Error: "provider unavailable"}},
	} {
		if err := v.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	for _, want := range []string{"attempt 2/4", "retry 2/3", "temporary", "provider unavailable", "History is preserved", "Send a new message"} {
		if !strings.Contains(out.String(), want) {
			t.Fatalf("missing %q in %q", want, out.String())
		}
	}
}
