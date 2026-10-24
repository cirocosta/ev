package event

import (
	"encoding/json"
	"strings"
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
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

func child(parent *Parent) Event {
	e := start()
	e.Session.Parent = parent
	return e
}

func TestFoldKeepsAValidParent(t *testing.T) {
	parent := &Parent{Session: NewID(), Machine: "xps", Call: "call_1"}
	s := fold(t, child(parent))
	if s.Session.Parent == nil || *s.Session.Parent != *parent {
		t.Fatalf("parent = %+v", s.Session.Parent)
	}
}

func TestFoldRejectsAMalformedParent(t *testing.T) {
	for name, parent := range map[string]*Parent{
		"short session": {Session: "abc", Call: "c1"},
		"upper case":    {Session: strings.ToUpper(NewID()), Call: "c1"},
		"no call":       {Session: NewID()},
	} {
		t.Run(name, func(t *testing.T) {
			e := child(parent)
			e.Seq = 1
			if err := (&State{}).Apply(e); err == nil {
				t.Fatal("applied a malformed parent")
			}
		})
	}
}

func TestDerivedIDsAreStableAndValid(t *testing.T) {
	parent := NewID()
	id := ChildID(parent, "call_1")
	if !ValidID(id) || id != ChildID(parent, "call_1") || id == ChildID(parent, "call_2") {
		t.Fatalf("child id %q", id)
	}
	// sha256("a/b") starts with these 32 hex characters.
	if got := ChildID("a", "b"); got != "c14cddc033f64b9dea80ea675cf280a0" {
		t.Fatalf("ChildID(a, b) = %s", got)
	}
	if task := TaskInputID(id); !ValidID(task) || task == id || task != TaskInputID(id) {
		t.Fatalf("task input id %q", task)
	}
}

func TestSettingsChangeTheSession(t *testing.T) {
	var s State
	events := []Event{
		{
			Seq:  1,
			Type: TypeSession,
			Session: &Session{
				ID:       "s",
				Settings: Settings{Model: "a", Effort: "low", Permissions: FullAccess},
			},
		},
		{Seq: 2, Type: TypeSettings, Settings: &Change{Effort: "high"}},
	}
	for _, e := range events {
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if s.Session.Settings.Model != "a" || s.Session.Settings.Effort != "high" {
		t.Fatalf("settings = %+v", s.Session.Settings)
	}
	if err := s.Apply(Event{Seq: 3, Type: TypeSettings, Settings: &Change{}}); err == nil {
		t.Fatal("an empty change applied")
	}
}

func TestFoldKeepsTheLatestSuccessfulPlan(t *testing.T) {
	call := llm.ToolCall{ID: "c1", Name: "plan", Arguments: []byte(`{}`)}
	planned := func(id string, failed bool, title string) Event {
		return Event{Type: TypeMessage, Message: &Message{
			Message: llm.Message{Role: llm.Tool, ToolCallID: id, Text: "ok"},
			Failed:  failed,
			Facts: &Facts{Plan: &Plan{Title: title, Steps: []Step{
				{Text: "a", Status: StepDone}, {Text: "b", Status: StepInProgress},
			}}},
		}}
	}
	s := fold(t,
		start(),
		input("i1", Queue, "go"),
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t1"}},
		message(llm.Message{Role: llm.User, Text: "go"}, "i1"),
		message(llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{call}}, ""),
		planned("c1", false, "first"),
		message(llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{call}}, ""),
		planned("c1", true, "refused"),
		Event{Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "t1", Status: Done}},
	)
	if s.Plan == nil || s.Plan.Title != "first" {
		t.Fatalf("plan = %+v", s.Plan)
	}
	if done, total, current := s.Plan.Progress(); done != 1 || total != 2 || current != "b" {
		t.Fatalf("progress = %d %d %q", done, total, current)
	}
}

func question(id string) Event {
	return Event{Type: TypeQuestion, Question: &Question{ID: id, CallID: "c1", Questions: []Query{
		{Question: "Which?", Options: []Option{{Title: "a"}, {Title: "b"}}},
	}}}
}

func TestFoldTracksAWaitingQuestion(t *testing.T) {
	turn := Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}}
	s := fold(t, start(), turn, question("q1"))
	if s.Question == nil || s.Question.ID != "q1" {
		t.Fatalf("question = %+v", s.Question)
	}
	answer := Event{Type: TypeAnswer, Answer: &Answer{
		Question: "q1", Answers: []Reply{{Options: []int{1}}},
	}}
	s = fold(t, start(), turn, question("q1"), answer)
	if s.Question != nil {
		t.Fatalf("answered question still waits: %+v", s.Question)
	}
	end := Event{Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "t"}}
	if s = fold(t, start(), turn, question("q1"), end); s.Question != nil {
		t.Fatal("the end of the turn left the question waiting")
	}
}

func TestFoldRejectsInconsistentAnswers(t *testing.T) {
	turn := Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}}
	for name, events := range map[string][]Event{
		"idle question":   {start(), question("q1")},
		"second question": {start(), turn, question("q1"), question("q2")},
		"stray answer":    {start(), turn, Event{Type: TypeAnswer, Answer: &Answer{Question: "q1"}}},
		"other question":  {start(), turn, question("q1"), Event{Type: TypeAnswer, Answer: &Answer{Question: "q2"}}},
		"reply count": {start(), turn, question("q1"), Event{Type: TypeAnswer, Answer: &Answer{
			Question: "q1", Answers: []Reply{{Text: "x"}, {Text: "y"}},
		}}},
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

func TestTimingIsLeftOutWhenUnknown(t *testing.T) {
	data, err := json.Marshal(Message{Message: llm.Message{Role: llm.Assistant, Text: "a"}})
	if err != nil {
		t.Fatal(err)
	}
	if got := string(data); got != `{"role":"assistant","text":"a"}` {
		t.Fatalf("message = %s", got)
	}
	data, err = json.Marshal(llm.Usage{InputTokens: 1})
	if err != nil {
		t.Fatal(err)
	}
	if got := string(data); got != `{"input_tokens":1,"output_tokens":0}` {
		t.Fatalf("usage = %s", got)
	}
}

// a person's title and description replace one field at a time, and an
// empty one clears the field, so that the label's shows again.
func TestFoldMeta(t *testing.T) {
	title, description, empty := "Fix the parser", "Make the parser accept tabs.", ""
	s := fold(t,
		start(),
		input("i1", Queue, "fix it"),
		Event{Type: TypeMeta, Meta: &MetaChange{Title: &title, Client: "view"}},
		Event{Type: TypeMeta, Meta: &MetaChange{Description: &description, Client: "cli"}},
	)
	if s.Title != "fix it" || s.Meta.Title == nil || s.Meta.Title.Text != title ||
		s.Meta.Title.Client != "view" || s.Meta.Description == nil ||
		s.Meta.Description.Text != description || s.Meta.Description.Client != "cli" {
		t.Fatalf("meta = %+v %+v", s.Meta.Title, s.Meta.Description)
	}
	if err := s.Apply(Event{
		Seq: 5, Type: TypeMeta, Meta: &MetaChange{Title: &empty, Client: "view"},
	}); err != nil {
		t.Fatal(err)
	}
	if s.Meta.Title != nil || s.Meta.Description == nil {
		t.Fatalf("after clearing the title: %+v %+v", s.Meta.Title, s.Meta.Description)
	}
	if err := s.Apply(Event{Seq: 6, Type: TypeMeta, Meta: &MetaChange{}}); err == nil {
		t.Fatal("a meta change without fields was folded")
	}
}
