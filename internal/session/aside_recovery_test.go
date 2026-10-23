package session

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func closingAsideLog(id string) []event.Event {
	events := longLog(id, 1, 0)
	events[0].Session.Cwd = ""
	events[0].Session.Fork = &event.Fork{Session: event.NewID(), Seq: 3}
	events[0].Session.Aside = &event.Aside{Policy: sideInstructions, RequestHash: "test"}
	return append(events, event.Event{
		Seq: uint64(len(events) + 1), Time: time.Now(), Type: event.TypeAsideClose,
	})
}

func TestAsideStartupWithLargeHeader(t *testing.T) {
	dir := t.TempDir()
	id, ordinary := event.NewID(), event.NewID()
	events := closingAsideLog(id)
	// a bounded header probe must fall back when it cannot classify the log.
	events[0].Session.Instructions = strings.Repeat("x", maxProvisioningBytes+1)
	writeEvents(t, dir, id, events)
	writeEvents(t, dir, ordinary, longLog(ordinary, 2, 1))
	m, err := NewManager(Deps{Dir: dir})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	s := m.sessions[id]
	if s == nil || s.Info().Archive == nil || !s.Info().Archive.Complete {
		t.Fatal("startup did not finish closing the aside with a large header")
	}
	if m.sessions[ordinary] != nil {
		t.Fatal("ordinary session loaded during aside recovery")
	}
}

func TestDescribeAsideRecovery(t *testing.T) {
	for _, tc := range []struct {
		name, suffix string
		invalid      bool
	}{
		{name: "complete"},
		{name: "torn", suffix: `{"seq":`},
		{name: "malformed final", suffix: "{broken}\n"},
		{name: "malformed interior", suffix: "{broken}\n{}\n", invalid: true},
		{name: "invalid fold", suffix: "{\"seq\":999,\"type\":\"aside_close\"}\n", invalid: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			m, err := NewManager(Deps{Dir: t.TempDir()})
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = m.Shutdown() }()
			id := event.NewID()
			events := closingAsideLog(id)
			data := encoded(t, events) + tc.suffix
			if err := os.WriteFile(
				filepath.Join(m.deps.Dir, id+".jsonl"),
				[]byte(data),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			info, err := m.describe(id)
			if tc.invalid {
				if err == nil {
					t.Fatal("invalid aside journal accepted")
				}
				return
			}
			if err != nil || !info.AsideClosing {
				t.Fatalf("describe: %+v, %v", info, err)
			}
		})
	}
}
