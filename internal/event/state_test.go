package event

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

// fold applies events with consecutive sequence numbers.
func fold(t *testing.T, events ...Event) *State {
	t.Helper()
	s := &State{}
	for i, e := range events {
		e.Seq = uint64(i + 1)
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	return s
}

func start() Event {
	return Event{Type: TypeSession, Session: &Session{
		ID: "s1", Cwd: "/w", Settings: Settings{Model: "m", Permissions: FullAccess},
	}}
}

func input(id, mode, text string) Event {
	return Event{Type: TypeInput, Input: &Input{ID: id, Mode: mode, Text: text}}
}

func message(m llm.Message, delivers string) Event {
	return Event{Type: TypeMessage, Message: &Message{Message: m, Input: delivers}}
}

func TestFoldTracksQueueTurnsAndConversation(t *testing.T) {
	call := llm.ToolCall{ID: "c1", Name: "shell", Arguments: []byte(`{}`)}
	s := fold(t,
		start(),
		input("i1", Queue, "  fix\n the   parser "),
		input("i2", Queue, "then test"),
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t1"}},
		message(llm.Message{Role: llm.User, Text: "fix the parser"}, "i1"),
		message(llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{call}}, ""),
	)
	if s.Title != "fix the parser" || s.Turn != "t1" {
		t.Fatalf("title %q turn %q", s.Title, s.Turn)
	}
	if queue := s.Queue(); len(queue) != 1 || queue[0].ID != "i2" {
		t.Fatalf("queue = %+v", queue)
	}
	if open := s.OpenCalls(); len(open) != 1 || open[0].ID != "c1" {
		t.Fatalf("open calls = %+v", open)
	}
	if !s.Seen("i1") || s.Seen("i9") {
		t.Fatal("seen inputs are wrong")
	}
	if got := s.Conversation(); len(got) != 2 || got[0].Role != llm.User {
		t.Fatalf("conversation = %+v", got)
	}
}

func TestFoldCompactionKeepsHistory(t *testing.T) {
	s := fold(t,
		start(),
		input("i1", Queue, "a"),
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t1"}},
		message(llm.Message{Role: llm.User, Text: "a"}, "i1"),
		message(llm.Message{Role: llm.Assistant, Text: "b"}, ""),
		Event{Type: TypeCompact, Compact: &Compact{Summary: "talked", Start: 1}},
	)
	got := s.Conversation()
	if len(s.Messages) != 2 || len(got) != 2 || !strings.Contains(got[0].Text, "talked") ||
		got[1].Text != "b" {
		t.Fatalf("conversation = %+v", got)
	}
}

func TestFoldRejectsInconsistentEvents(t *testing.T) {
	for name, events := range map[string][]Event{
		"no session first":  {input("i1", Queue, "x")},
		"duplicate input":   {start(), input("i1", Queue, "x"), input("i1", Queue, "x")},
		"message idle":      {start(), message(llm.Message{Role: llm.User}, "")},
		"unknown input":     {start(), Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}}, message(llm.Message{Role: llm.User}, "i9")},
		"stray decision":    {start(), Event{Type: TypeDecision, Decision: &Decision{Approval: "a"}}},
		"end of other turn": {start(), Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}}, Event{Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "u"}}},
		"bad mode":          {start(), input("i1", "later", "x")},
	} {
		t.Run(name, func(t *testing.T) {
			s := &State{}
			var err error
			for i, e := range events {
				e.Seq = uint64(i + 1)
				if err = s.Apply(e); err != nil {
					break
				}
			}
			if err == nil {
				t.Fatal("applied an inconsistent log")
			}
		})
	}
}

func TestFoldRequiresConsecutiveSequence(t *testing.T) {
	s := &State{}
	e := start()
	e.Seq = 2
	if err := s.Apply(e); err == nil {
		t.Fatal("applied an event out of sequence")
	}
}
