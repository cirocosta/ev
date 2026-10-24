package event

import (
	"strings"
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestHumanFileEditIsImmediateContextNotInput(t *testing.T) {
	var state State
	if err := state.Apply(
		Event{Seq: 1, Type: TypeSession, Session: &Session{ID: NewID()}},
	); err != nil {
		t.Fatal(err)
	}
	edit := FileEdit{
		Client: "person",
		Edit: EditFacts{
			Path:       "/work/note",
			Before:     "old",
			BeforeHash: baselineHash("old"),
			AfterHash:  baselineHash("new"),
			Added:      1,
			Removed:    1,
		},
	}
	if err := state.Apply(Event{Seq: 2, Type: TypeFileEdit, FileEdit: &edit}); err != nil {
		t.Fatal(err)
	}
	if !state.Touched(edit.Edit.Path) || state.Turn != "" || state.Title != "" ||
		len(state.Queue()) != 0 {
		t.Fatalf("edit changed turn/input: %+v", state)
	}
	messages := state.Conversation()
	if len(messages) != 1 || messages[0].Role != llm.User ||
		!strings.Contains(messages[0].Text, "native file editor") {
		t.Fatalf("context: %+v", messages)
	}
}

func TestHumanFileEditValidationLeavesStateUnchanged(t *testing.T) {
	for _, c := range []struct {
		name string
		edit *FileEdit
	}{
		{"missing", nil},
		{"client", &FileEdit{Edit: EditFacts{Path: "/work/note"}}},
		{"hash", &FileEdit{Client: "person", Edit: EditFacts{Path: "/work/note", BeforeHash: "invalid", AfterHash: baselineHash("new")}}},
		{"baseline", &FileEdit{Client: "person", Edit: EditFacts{Path: "/work/note", Before: "wrong", BeforeHash: baselineHash("old"), AfterHash: baselineHash("new")}}},
	} {
		t.Run(c.name, func(t *testing.T) {
			var state State
			if err := state.Apply(
				Event{Seq: 1, Type: TypeSession, Session: &Session{ID: NewID()}},
			); err != nil {
				t.Fatal(err)
			}
			if err := state.Apply(Event{Seq: 2, Type: TypeFileEdit, FileEdit: c.edit}); err == nil {
				t.Fatal("invalid edit accepted")
			}
			if state.LastSeq != 1 || len(state.Messages) != 0 {
				t.Fatal("invalid edit mutated state")
			}
		})
	}
}

func TestFileEditHashesAreCanonical(t *testing.T) {
	for _, hash := range []string{"0123456789abcdef", "0000000000000000", "ffffffffffffffff"} {
		if !validHash(hash) {
			t.Fatalf("valid hash rejected: %q", hash)
		}
	}
	for _, hash := range []string{"", "0123456789abcde", "0123456789abcdef0", "0123456789ABCDEF", "0123456789abcdeg", "\x000123456789abcde", "界123456789abcd"} {
		if validHash(hash) {
			t.Fatalf("invalid hash accepted: %q", hash)
		}
	}
}
