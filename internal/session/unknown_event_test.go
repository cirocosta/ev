package session

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// futureLine is an event of a type this server does not know, with a
// payload in a field it does not know either.
const futureLine = `{"seq":%d,"time":"2026-10-21T10:00:00Z","type":"future.thing",` +
	`"future_thing":{"weight":3,"note":"from a newer server"}}`

// futureLog writes a log a newer server could have written: a turn that
// is still open when the log ends, with an event of an unknown type in
// it, as after a crash.
func futureLog(t *testing.T, h *harness) (string, string) {
	t.Helper()
	id := event.NewID()
	lines := []string{
		fmt.Sprintf(`{"seq":1,"time":"2026-10-21T10:00:00Z","type":"session",`+
			`"session":{"id":%q,"cwd":%q,"settings":{"model":"fake","permissions":"full-access"}}}`,
			id, h.dir),
		fmt.Sprintf(futureLine, 2),
		`{"seq":3,"time":"2026-10-21T10:00:01Z","type":"input","input":{"id":"` +
			strings.Repeat("a", 32) + `","text":"hi","mode":"steer"},"extra":true}`,
		`{"seq":4,"time":"2026-10-21T10:00:01Z","type":"turn.start","turn_start":{"id":"t1"}}`,
		fmt.Sprintf(futureLine, 5),
	}
	path := filepath.Join(h.manager.deps.Dir, id+".jsonl")
	if err := os.WriteFile(path, []byte(strings.Join(lines, "\n")+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	return id, fmt.Sprintf(futureLine, 2)
}

func TestLogsWithUnknownEventTypesLoadReplayAndRecover(t *testing.T) {
	h := newHarness(t)
	id, future := futureLog(t, h)
	infos, err := h.manager.List()
	if err != nil {
		t.Fatal(err)
	}
	listed := false
	for _, info := range infos {
		listed = listed || info.ID == id
	}
	if !listed {
		t.Fatal("the listing left out a log with an unknown event type")
	}
	s, err := h.manager.Get(id)
	if err != nil {
		t.Fatalf("a log with an unknown event type did not load: %v", err)
	}
	snapshot := s.snapshot()
	// recovery ends the turn the crash left open, after the unknown event.
	if snapshot.Turn != "" || snapshot.Ended == nil || snapshot.Ended.Status != event.Interrupted {
		t.Fatalf("recovery left turn %q, ended %+v", snapshot.Turn, snapshot.Ended)
	}
	sub := subscribe(t, s)
	defer sub.Close()
	replay := replayed(t, sub)
	if !strings.Contains(replay, future+"\n") {
		t.Fatalf("the unknown event lost its line in the replay:\n%s", replay)
	}
	// later events append and fold after it as usual.
	tweak(t, s, 1)
	if reloaded := h.reload(s); reloaded.snapshot().LastSeq != s.snapshot().LastSeq {
		t.Fatal("the log did not reload after appending to it")
	}
}
