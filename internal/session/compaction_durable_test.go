package session

import (
	"encoding/json"
	"errors"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

type compactSyncFile struct {
	journalFile
	calls int
	fault error
}

func (f *compactSyncFile) Sync() error {
	f.calls++
	if f.fault != nil {
		return f.fault
	}
	return f.journalFile.Sync()
}

func TestCompactionSyncBeforeReuse(t *testing.T) {
	for _, fail := range []bool{false, true} {
		name := "success"
		if fail {
			name = "sync failure"
		}
		t.Run(name, func(t *testing.T) {
			s := newHarness(t).create(event.FullAccess)
			host := diagnosticTurn(t, s)
			if err := host.Record(
				event.Message{Message: llm.Message{Role: llm.User, Text: "old"}},
			); err != nil {
				t.Fatal(err)
			}
			probe := &compactSyncFile{journalFile: s.journal.file}
			if fail {
				probe.fault = errors.New("injected compact sync failure")
			}
			s.journal.file = probe
			checkpoint := event.Compact{
				Replay: &llm.Replay{
					Provider: "codex",
					Model:    "fake",
					Items: []json.RawMessage{
						json.RawMessage(`{"type":"compaction","encrypted_content":"cipher"}`),
					},
				},
			}
			err := host.Compacted(checkpoint, 0)
			if probe.calls != 1 {
				t.Fatalf("compaction returned before Sync: calls=%d err=%v", probe.calls, err)
			}
			if fail {
				if !errors.Is(err, probe.fault) || !errors.Is(s.broken, probe.fault) {
					t.Fatalf("err=%v broken=%v", err, s.broken)
				}
				if next := host.Record(
					event.Message{
						Message: llm.Message{Role: llm.Assistant, Text: "must not continue"},
					},
				); !errors.Is(
					next,
					probe.fault,
				) {
					t.Fatalf("continued after failed checkpoint sync: %v", next)
				}
			} else if err != nil {
				t.Fatal(err)
			}
		})
	}
}
