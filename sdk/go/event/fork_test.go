package event

import (
	"encoding/json"
	"testing"
	"time"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestForkPrefixIdle(t *testing.T) {
	source := []Event{
		{
			Seq:     1,
			Type:    TypeSession,
			Session: &Session{ID: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", Cwd: "/tmp"},
		},
		{Seq: 2, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{
			Seq:  3,
			Type: TypeMessage,
			Message: &Message{
				Message: llm.Message{
					Role:      llm.Assistant,
					Phase:     "commentary",
					ToolCalls: []llm.ToolCall{{ID: "call", Name: "shell"}},
					Replay: &llm.Replay{
						Provider: "codex-output",
						Model:    "test",
						Items: []json.RawMessage{
							json.RawMessage(
								`{"type":"function_call","call_id":"call","name":"shell","arguments":"{}"}`,
							),
						},
					},
				},
			},
		},
	}
	out, err := ForkEvents(source, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", 3)
	if err != nil {
		t.Fatal(err)
	}
	var state State
	for _, e := range out {
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if state.Turn != "" || len(state.OpenCalls()) != 0 || len(state.Messages) != 2 {
		t.Fatalf("not normalized: %+v", state)
	}
	if source[0].Session.ID != "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" {
		t.Fatal("source changed")
	}
	inherited := state.Messages[0]
	if inherited.Phase != "commentary" || inherited.Replay == nil ||
		inherited.Replay.Provider != "codex-output" {
		t.Fatalf("lost Codex output across fork: %+v", inherited)
	}
	inherited.Replay.Items[0][0] = ' '
	if source[2].Message.Replay.Items[0][0] != '{' {
		t.Fatal("fork replay aliases the source")
	}
	if _, err := ForkEvents(
		source,
		"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
		2,
	); err == nil {
		t.Fatal("accepted non-message")
	}
}

func TestNestedForksKeepOriginalCacheRouting(t *testing.T) {
	source := []Event{
		{
			Seq:     1,
			Type:    TypeSession,
			Session: &Session{ID: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", Cwd: "/tmp"},
		},
		{Seq: 2, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{
			Seq:     3,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.User, Text: "hello"}},
		},
	}
	first, err := ForkEvents(source, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", 3)
	if err != nil {
		t.Fatal(err)
	}
	second, err := ForkEvents(first, "cccccccccccccccccccccccccccccccc", 3)
	if err != nil {
		t.Fatal(err)
	}
	for _, log := range [][]Event{first, second} {
		if log[0].Session.CacheKey != source[0].Session.ID ||
			log[0].Session.ID == source[0].Session.ID {
			t.Fatalf("fork lost routing or reused session identity: %+v", log[0].Session)
		}
	}
	if source[0].Session.CacheKey != "" {
		t.Fatal("fork changed the source header")
	}
}

func TestForkPreservesHiddenMessagesAndCompaction(t *testing.T) {
	source := []Event{
		{
			Seq:     1,
			Type:    TypeSession,
			Session: &Session{ID: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", Cwd: "/tmp"},
		},
		{Seq: 2, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{
			Seq:  3,
			Type: TypeMessage,
			Message: &Message{
				Message: llm.Message{Role: llm.User, Text: "hidden"},
				Skill:   "catalog",
			},
		},
		{Seq: 4, Type: TypeCompact, Compact: &Compact{Start: 1, Summary: "earlier"}},
		{
			Seq:     5,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "answer"}},
		},
	}
	out, err := ForkEvents(source, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", 5)
	if err != nil {
		t.Fatal(err)
	}
	var state State
	for _, e := range out {
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if len(state.Messages) != 2 || state.Compact.Start != 1 ||
		state.Messages[0].Skill != "catalog" {
		t.Fatalf("lost hidden history: %+v", state)
	}
	out[2].Message.Text = "changed"
	if source[2].Message.Text != "hidden" {
		t.Fatal("aliased message")
	}
}

func TestForkRemovesDelegationLifecycle(t *testing.T) {
	source := NewID()
	child := ChildID(source, "call")
	events := []Event{
		{Seq: 1, Type: TypeSession, Session: &Session{ID: source, Cwd: "/tmp"}},
		{
			Seq:  2,
			Type: TypeDelegation,
			Delegation: &Delegation{
				Action:      "start",
				Child:       child,
				Call:        "call",
				Task:        "work",
				Permissions: Ask,
				Status:      "starting",
			},
		},
		{Seq: 3, Type: TypeApproval, Approval: &Approval{ID: "approval", Delegation: child}},
		{Seq: 4, Type: TypeDecision, Decision: &Decision{Approval: "approval", Approved: true}},
		{
			Seq:        5,
			Type:       TypeDelegation,
			Delegation: &Delegation{Action: "update", Child: child, Status: Done, Text: "answer"},
		},
		{Seq: 6, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
	}
	var original State
	for _, e := range events {
		if err := original.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	events = append(
		events,
		Event{
			Seq:  7,
			Type: TypeMessage,
			Message: &Message{
				Message: llm.Message{
					Role: llm.User,
					Text: DelegationText(*original.Delegation(child)),
				},
				Delegation: child,
			},
		},
	)
	out, err := ForkEvents(events, NewID(), 7)
	if err != nil {
		t.Fatal(err)
	}
	var state State
	for _, e := range out {
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if len(state.Delegations) != 0 || state.Approval != nil {
		t.Fatal("fork retained active delegation")
	}
	// the delivered result stays generated context, never the person's words.
	if state.Messages[0].Delegation != child {
		t.Fatalf("delivered result lost its marker: %+v", state.Messages[0])
	}
	// only a fork may hold results of children it does not own.
	var plain State
	out[0].Session.Fork = nil
	for _, e := range out {
		if err := plain.Apply(e); err != nil {
			return
		}
	}
	t.Fatal("a session that is not a fork accepted a result of a child it does not own")
}

func TestForkAdoptsSessionFacts(t *testing.T) {
	source, target := NewID(), NewID()
	fact := Fact{ID: "f1", Level: LevelSession, Scope: source, Text: "keep the cache warm"}
	other := Fact{ID: "f2", Level: LevelProject, Scope: "project", Text: "project fact"}
	at := time.Date(2026, 10, 1, 0, 0, 0, 0, time.UTC)
	events := []Event{
		{Seq: 1, Time: at, Type: TypeSession, Session: &Session{ID: source, Cwd: "/tmp"}},
		{Seq: 2, Time: at, Type: TypeMemory, Memory: &Version{Fact: fact, Change: "add"}},
		{Seq: 3, Time: at, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{
			Seq:  4,
			Time: at,
			Type: TypeMessage,
			Message: &Message{
				Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "c"}}},
			},
		},
		{
			Seq:  5,
			Time: at,
			Type: TypeMessage,
			Message: &Message{
				Message: llm.Message{Role: llm.Tool, ToolCallID: "c", Text: "ok"},
				Facts: &Facts{
					Memory: &MemoryFacts{Action: "add", Facts: []Fact{fact, other}},
				},
			},
		},
	}
	out, err := ForkEvents(events, target, 5)
	if err != nil {
		t.Fatal(err)
	}
	var state State
	for _, e := range out {
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	facts := state.SessionFacts()
	if len(facts) != 1 || facts[0].Scope != target {
		t.Fatalf("session facts: %+v", facts)
	}
	if got := out[4].Message.Facts.Memory.Facts; got[0].Scope != target ||
		got[1].Scope != other.Scope {
		t.Fatalf("tool facts: %+v", got)
	}
	if last := out[len(out)-1]; last.Type != TypeTurnEnd || !last.Time.Equal(at) {
		t.Fatalf("the open turn must end at its last message: %+v", last)
	}
	if events[1].Memory.Scope != source {
		t.Fatal("source changed")
	}
}

func TestForkSettingsAtMessageBoundary(t *testing.T) {
	initial := Settings{Provider: "codex", Model: "initial", Effort: "low", Permissions: Ask}
	atBoundary := Settings{Provider: "claude", Model: "boundary", Effort: "high", Permissions: Ask}
	later := Settings{Provider: "other", Model: "later", Effort: "medium", Permissions: Ask}
	source := []Event{
		{Seq: 1, Type: TypeSession, Session: &Session{
			ID: NewID(), Cwd: "/tmp", Instructions: "project instructions", Settings: initial,
		}},
		{Seq: 2, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{
			Seq:     3,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.User, Text: "first"}},
		},
		{Seq: 4, Type: TypeSettings, Settings: &Change{Provider: "claude", Model: "boundary"}},
		{Seq: 5, Type: TypeSettings, Settings: &Change{Effort: "high"}},
		{
			Seq:     6,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "boundary"}},
		},
		{
			Seq:      7,
			Type:     TypeSettings,
			Settings: &Change{Provider: "other", Model: "later", Effort: "medium"},
		},
		{
			Seq:     8,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "later"}},
		},
		{Seq: 9, Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "turn", Status: Done}},
	}
	original := foldForkTestEvents(t, source)
	if original.Session.Settings != later {
		t.Fatalf("source settings = %+v, want %+v", original.Session.Settings, later)
	}
	for _, test := range []struct {
		name     string
		seq      uint64
		settings Settings
		messages int
		lastText string
	}{
		{name: "before changes", seq: 3, settings: initial, messages: 1, lastText: "first"},
		{name: "after partial changes", seq: 6, settings: atBoundary, messages: 2, lastText: "boundary"},
	} {
		t.Run(test.name, func(t *testing.T) {
			out, err := ForkEvents(source, NewID(), test.seq)
			if err != nil {
				t.Fatal(err)
			}
			state := foldForkTestEvents(t, out)
			if state.Session.Settings != test.settings {
				t.Fatalf("fork settings = %+v, want %+v", state.Session.Settings, test.settings)
			}
			if state.Session.Instructions != "project instructions" {
				t.Fatalf("fork instructions = %q", state.Session.Instructions)
			}
			if len(state.Messages) != test.messages ||
				state.Messages[len(state.Messages)-1].Text != test.lastText {
				t.Fatalf(
					"fork messages = %+v, want %d ending at %q",
					state.Messages,
					test.messages,
					test.lastText,
				)
			}
		})
	}
}

func TestForkClearsPendingInteractionAndInput(t *testing.T) {
	for _, kind := range []string{TypeApproval, TypeQuestion} {
		t.Run(kind, func(t *testing.T) {
			pending := Event{Seq: 6, Type: kind}
			call := llm.ToolCall{ID: "call", Name: "shell"}
			if kind == TypeApproval {
				pending.Approval = &Approval{
					ID:     "approval",
					CallID: call.ID,
					Tool:   call.Name,
					Effect: "run command",
				}
			} else {
				call.Name = "ask"
				pending.Question = &Question{
					ID:        "question",
					CallID:    call.ID,
					Questions: []Query{{Question: "Continue?"}},
				}
			}
			source := []Event{
				{Seq: 1, Type: TypeSession, Session: &Session{ID: NewID(), Cwd: "/tmp"}},
				{
					Seq:   2,
					Type:  TypeInput,
					Input: &Input{ID: "delivered", Mode: Queue, Text: "start"},
				},
				{Seq: 3, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
				{
					Seq:  4,
					Type: TypeMessage,
					Message: &Message{
						Input:   "delivered",
						Message: llm.Message{Role: llm.User, Text: "start"},
					},
				},
				{
					Seq:  5,
					Type: TypeMessage,
					Message: &Message{
						Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{call}},
					},
				},
				pending,
				{
					Seq:   7,
					Type:  TypeInput,
					Input: &Input{ID: "queued", Mode: Queue, Text: "later turn"},
				},
				{
					Seq:   8,
					Type:  TypeInput,
					Input: &Input{ID: "steering", Mode: Steer, Text: "change course"},
				},
				{
					Seq:     9,
					Type:    TypeMessage,
					Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "waiting"}},
				},
			}
			original := foldForkTestEvents(t, source)
			if len(original.Queue()) != 2 ||
				(original.Approval == nil && original.Question == nil) {
				t.Fatalf("source is not waiting with queued input: %+v", original)
			}
			out, err := ForkEvents(source, NewID(), 9)
			if err != nil {
				t.Fatal(err)
			}
			state := foldForkTestEvents(t, out)
			if state.Turn != "" || state.Approval != nil || state.Question != nil ||
				len(state.Queue()) != 0 {
				t.Fatalf("fork still has pending work: %+v", state)
			}
			if state.Ended == nil || state.Ended.ID != "turn" || state.Ended.Status != Interrupted {
				t.Fatalf("fork did not interrupt historical turn: %+v", state.Ended)
			}
			if len(state.OpenCalls()) != 0 || len(state.Messages) != 4 {
				t.Fatalf("fork lost history or left unresolved calls: %+v", state.Messages)
			}
			result := state.Messages[3]
			if result.Role != llm.Tool || result.ToolCallID != call.ID || !result.Failed {
				t.Fatalf("historical call lacks a failed result: %+v", result)
			}
			if !state.Seen("queued") || !state.Seen("steering") {
				t.Fatal("discarded input lost its accepted identity")
			}
			continuation := []Event{
				{Type: TypeInput, Input: &Input{ID: "fresh", Mode: Queue, Text: "new work"}},
				{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "fresh-turn"}},
				{
					Type: TypeMessage,
					Message: &Message{
						Input:   "fresh",
						Message: llm.Message{Role: llm.User, Text: "new work"},
					},
				},
				{Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "fresh-turn", Status: Done}},
			}
			for _, e := range continuation {
				e.Seq = state.LastSeq + 1
				if err := state.Apply(e); err != nil {
					t.Fatalf("independent continuation: %v", err)
				}
			}
			if len(state.Queue()) != 0 || len(state.Messages) != 5 ||
				state.Messages[4].Input != "fresh" {
				t.Fatalf("continuation delivered historical input: %+v", state.Messages)
			}
		})
	}
}

func foldForkTestEvents(t *testing.T, events []Event) State {
	t.Helper()
	var state State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			t.Fatalf("fold event %d (%s): %v", e.Seq, e.Type, err)
		}
	}
	return state
}
