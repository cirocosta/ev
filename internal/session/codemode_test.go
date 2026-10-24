package session

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// codeResultFault fails after the real nested write, before its result is durable.
type codeResultFault struct{ *recoverableFile }

func (f *codeResultFault) Write(data []byte) (int, error) {
	var e event.Event
	if err := json.Unmarshal(data, &e); err != nil {
		return 0, err
	}
	if e.Message != nil && e.Message.ParentCall != "" && e.Message.Role == llm.Tool {
		f.fault = "zero"
	}
	return f.recoverableFile.Write(data)
}

func TestCodeModeWriteResultFailureRecovery(t *testing.T) {
	for _, reload := range []bool{false, true} {
		name := "retry"
		if reload {
			name = "reload"
		}
		t.Run(name, func(t *testing.T) {
			args, err := json.Marshal(
				map[string]string{
					"source": `(do (call "write_file" (object "path" "first" "content" "written")) (call "write_file" (object "path" "second" "content" "must not run")))`,
				},
			)
			if err != nil {
				t.Fatal(err)
			}
			h := newHarness(t, call("codemode", string(args)))
			s := h.create(event.FullAccess)
			file := &recoverableFile{journalFile: s.journal.file}
			s.journal.file = &codeResultFault{file}
			input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "write files"}
			if err := s.Submit("a", input); err != nil {
				t.Fatal(err)
			}
			s.turns.Wait()
			if s.recovery == nil || s.journal.pending == nil {
				t.Fatal("missing journal failure")
			}
			first := filepath.Join(h.dir, "first")
			data, err := os.ReadFile(first)
			if err != nil || string(data) != "written" {
				t.Fatalf("actual write: %q, %v", data, err)
			}
			if _, err := os.Stat(filepath.Join(h.dir, "second")); !os.IsNotExist(err) {
				t.Fatalf("later call executed: %v", err)
			}
			// replacing the effect makes any automatic replay observable.
			if err := os.WriteFile(first, []byte("preserve"), 0o600); err != nil {
				t.Fatal(err)
			}
			file.fault = ""
			s.journal.file = file
			if reload {
				id, dir := s.state.Session.ID, h.manager.deps.Dir
				// close the journal without repairing the pending record, as a crash would.
				if err := s.journal.file.Close(); err != nil {
					t.Fatal(err)
				}
				m, err := NewManager(Deps{Dir: dir, Runtime: native(h.model, 100000)})
				if err != nil {
					t.Fatal(err)
				}
				defer func() { _ = m.Shutdown() }()
				s, err = m.Get(id)
				if err != nil {
					t.Fatal(err)
				}
			} else if err := s.Submit("a", input); err != nil {
				t.Fatal(err)
			}
			s.turns.Wait()
			if s.state.Turn != "" || len(s.state.OpenCalls()) != 0 {
				t.Fatal("recovery left unresolved calls")
			}
			if reload {
				found := false
				for _, e := range s.events {
					if e.Message != nil && e.Message.ParentCall != "" &&
						e.Message.Role == llm.Tool {
						found = e.Message.Failed &&
							strings.Contains(e.Message.Text, "outcome is unknown")
					}
				}
				if !found {
					t.Fatal("reload did not record unknown nested outcome")
				}
			}
			data, err = os.ReadFile(first)
			if err != nil || string(data) != "preserve" {
				t.Fatalf("write reexecuted: %q, %v", data, err)
			}
			h.model.mu.Lock()
			requests := len(h.model.requests)
			h.model.mu.Unlock()
			if requests != 1 {
				t.Fatalf("automatic model continuation: %d requests", requests)
			}
			assertJournalMatches(t, s)
		})
	}
}

func TestCodeModeWriteJournalAndProviderContext(t *testing.T) {
	args, err := json.Marshal(
		map[string]string{
			"source": `(call "write_file" (object "path" "sample" "content" "hello"))`,
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	h := newHarness(t, call("codemode", string(args)), say("done"))
	s := h.create(event.FullAccess)
	submit(t, s, "a", event.Queue, "write sample")
	s.turns.Wait()
	data, err := os.ReadFile(filepath.Join(h.dir, "sample"))
	if err != nil || string(data) != "hello" {
		t.Fatalf("write: %q, %v", data, err)
	}
	var intents, results int
	for _, e := range s.events {
		if e.Message == nil || e.Message.ParentCall == "" {
			continue
		}
		switch e.Message.Role {
		case llm.Assistant:
			intents++
		case llm.Tool:
			results++
		}
	}
	if intents != 1 || results != 1 {
		t.Fatalf("nested journal intents=%d results=%d", intents, results)
	}
	for _, m := range h.model.request(1).Messages {
		for _, c := range m.ToolCalls {
			if c.Name == "write_file" {
				t.Fatal("nested intent leaked into provider context")
			}
		}
		if m.Role == llm.Tool && m.ToolCallID != "c-codemode" {
			t.Fatal("nested result leaked into provider context")
		}
	}
	if len(s.state.OpenCalls()) != 0 || s.state.Turn != "" {
		t.Fatal("turn did not close")
	}
	assertJournalMatches(t, s)
}
