package routine

import (
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func TestJevDoesNotAuditAsides(t *testing.T) {
	dir := t.TempDir()
	id := event.NewID()
	writeLog(t, dir, id, []event.Event{
		{
			Type: event.TypeSession,
			Session: &event.Session{
				ID:    id,
				Aside: &event.Aside{Policy: "fixed", RequestHash: "hash"},
			},
		},
		{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{ID: "answer", Status: event.Done}},
	}...)
	j := &Jev{Dir: dir, Since: time.Hour}
	targets, err := j.Targets(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if len(targets) != 0 {
		t.Fatalf("aside scheduled automatic audit: %+v", targets)
	}
}
