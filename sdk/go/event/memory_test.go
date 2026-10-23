package event

import (
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func memoryResult(call, action string, facts ...Fact) Event {
	return Event{Type: TypeMessage, Message: &Message{
		Message: llm.Message{Role: llm.Tool, ToolCallID: call, Text: "ok"},
		Facts:   &Facts{Memory: &MemoryFacts{Action: action, Facts: facts}},
	}}
}

func recall(facts ...Fact) Event {
	return Event{Type: TypeMessage, Message: &Message{
		Message: llm.Message{Role: llm.User, Text: MemoryHeader + " notes"},
		Memory:  &Recall{Facts: facts},
	}}
}

// TestFoldKeepsSessionFactsAndWhatTheModelSaw folds a recall, a memory
// call that adds a session fact, a move of that fact out by a person,
// and a compaction, which leaves the model having seen nothing.
func TestFoldKeepsSessionFactsAndWhatTheModelSaw(t *testing.T) {
	project := Fact{ID: "m00000000p1", Level: LevelProject, Scope: "g/c/ev", Text: "p"}
	ours := Fact{ID: "m00000000s1", Level: LevelSession, Scope: "s1", Text: "s"}
	moved := ours
	moved.Level, moved.Scope = LevelProject, "g/c/ev"
	call := llm.ToolCall{ID: "c1", Name: "memory", Arguments: []byte(`{}`)}
	events := []Event{
		start(),
		input("i1", Queue, "a"),
		{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t1"}},
		recall(project),
		message(llm.Message{Role: llm.User, Text: "a"}, "i1"),
		message(llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{call}}, ""),
		memoryResult("c1", MemoryAdd, ours),
	}
	s := fold(t, events...)
	if got := s.SessionFacts(); len(got) != 1 || got[0].ID != ours.ID {
		t.Fatalf("session facts = %+v", got)
	}
	if seen := s.Recalled(); len(seen) != 2 {
		t.Fatalf("seen = %+v", seen)
	}
	s = fold(t, append(events,
		Event{Type: TypeMemory, Memory: &Version{Fact: moved, Change: ChangeMove}},
		Event{Type: TypeCompact, Compact: &Compact{Summary: "talked", Start: 4}},
	)...)
	if got := s.SessionFacts(); len(got) != 0 {
		t.Fatalf("a moved fact stays: %+v", got)
	}
	if all := s.AllSessionFacts(); len(all) != 1 || !all[0].Forgotten {
		t.Fatalf("the tombstone is %+v", all)
	}
	if seen := s.Recalled(); len(seen) != 0 {
		t.Fatalf("after a compaction the model saw %+v", seen)
	}
}

func TestFoldRejectsForeignFacts(t *testing.T) {
	for name, v := range map[string]Version{
		"another session": {Fact: Fact{ID: "m00000000s1", Level: LevelSession, Scope: "s2"}},
		"never ours":      {Fact: Fact{ID: "m00000000p1", Level: LevelProject, Scope: "g/c/ev"}},
		"no id":           {Fact: Fact{Level: LevelSession, Scope: "s1"}},
	} {
		s := fold(t, start())
		if err := s.Apply(Event{Seq: 2, Type: TypeMemory, Memory: &v}); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
}
