package session

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func editEvent(edit event.EditFacts) event.Event {
	return event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.Tool},
		Facts:   &event.Facts{Edit: &edit},
	}}
}

func TestChangesCompareTheFirstVersionWithNow(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "a.txt")
	write := func(content string) {
		if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	v1, v2, v3 := "a\nb\n", "a\nB\n", "a\nB\nc\n"
	edit := func(before, after string, first bool) event.Event {
		facts := event.EditFacts{
			Path:       path,
			BeforeHash: tool.Hash(before),
			AfterHash:  tool.Hash(after),
		}
		if first {
			facts.Before = before
		}
		return editEvent(facts)
	}
	events := []event.Event{edit(v1, v2, true), edit(v2, v3, false)}
	write(v3)
	c := touchedFiles(events)[0].change()
	if c.Edits != 2 || c.Added != 2 || c.Removed != 1 || c.Note != "" || len(c.Net.Hunks) != 1 {
		t.Fatalf("net change = %+v", c)
	}
	// a change made elsewhere shows in the diff and is named.
	write(v3 + "d\n")
	if c := touchedFiles(events)[0].change(); c.Added != 3 ||
		c.Note != "It changed after this session last changed it." {
		t.Fatalf("changed after = %+v", c)
	}
	write(v3)
	broken := []event.Event{edit(v1, v2, true), edit("x\n", v3, false)}
	if c := touchedFiles(broken)[0].change(); c.Note !=
		"It also changed outside this session between its changes." {
		t.Fatalf("changed between = %+v", c)
	}
	// without the first version, no net diff shows.
	if c := touchedFiles([]event.Event{edit(v1, v3, false)})[0].change(); c.Net != nil ||
		c.Note == "" {
		t.Fatalf("no first version = %+v", c)
	}
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	if c := touchedFiles(events)[0].change(); c.Removed != 2 || c.Note != "It is gone now." {
		t.Fatalf("gone = %+v", c)
	}
}

// write is a step that writes content to f.txt with call id id.
func write(id, content string) step {
	return func(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
		args, _ := json.Marshal(map[string]string{"path": "f.txt", "content": content})
		return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{
			ID: id, Name: "write_file", Arguments: args,
		}}}}, nil
	}
}

func TestOnlyTheFirstChangeKeepsTheFirstVersion(t *testing.T) {
	h := newHarness(t, write("w1", "two\n"), write("w2", "three\n"), say("done"))
	if err := os.WriteFile(filepath.Join(h.dir, "f.txt"), []byte("one\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "write twice")
	await(t, sub, event.TypeTurnEnd)
	var kept []string
	for _, e := range s.events {
		if m := e.Message; m != nil && m.Facts != nil && m.Facts.Edit != nil {
			kept = append(kept, m.Facts.Edit.Before)
		}
	}
	if len(kept) != 2 || kept[0] != "one\n" || kept[1] != "" {
		t.Fatalf("first versions kept: %q", kept)
	}
	changes := s.Changes()
	if len(changes) != 1 || changes[0].Edits != 2 || changes[0].Note != "" ||
		changes[0].Added != 1 || changes[0].Removed != 1 {
		t.Fatalf("changes = %+v", changes)
	}
}
