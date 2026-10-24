package event

import (
	"encoding/json"
	"strings"
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestPromptRequiresActiveTurnAndScope(t *testing.T) {
	for _, p := range []*Prompt{nil, {Turn: "other", Scope: "system"}, {Turn: "turn", Scope: "unknown"}} {
		s := State{Turn: "turn"}
		if err := s.applyPrompt(Event{Prompt: p}); err == nil {
			t.Fatalf("accepted invalid prompt: %+v", p)
		}
		if s.Prompt != nil {
			t.Fatal("invalid prompt changed state")
		}
	}
	for _, scope := range []string{"system", "append"} {
		s := State{Turn: "turn"}
		p := &Prompt{Turn: "turn", Scope: scope, Instructions: "exact text"}
		if err := s.applyPrompt(Event{Prompt: p}); err != nil {
			t.Fatal(err)
		}
		if s.Prompt == nil || s.Prompt.Instructions != p.Instructions || s.Prompt.Scope != p.Scope {
			t.Fatal("prompt not retained")
		}
	}
}

func TestPromptBodyReferenceHydratesAndRejectsStaleDefinitions(t *testing.T) {
	s := fold(
		t,
		Event{Type: TypeSession, Session: &Session{ID: NewID()}},
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}},
		Event{Type: TypePrompt, Prompt: &Prompt{Turn: "t", Scope: "system", Instructions: "first"}},
	)
	if err := s.Apply(
		Event{Seq: 4, Type: TypePrompt, Prompt: &Prompt{Turn: "t", Scope: "system", BodyRef: 3}},
	); err != nil {
		t.Fatal(err)
	}
	if s.Prompt.Instructions != "first" || s.PromptSeq != 4 {
		t.Fatal("reference lost definitions")
	}
	if err := s.Apply(
		Event{
			Seq:    5,
			Type:   TypePrompt,
			Prompt: &Prompt{Turn: "t", Scope: "system", Instructions: "second"},
		},
	); err != nil {
		t.Fatal(err)
	}
	before := s.Prompt
	for _, p := range []Prompt{{Turn: "t", Scope: "system", BodyRef: 3}, {Turn: "other", Scope: "system", BodyRef: 5}, {Turn: "t", Scope: "append", BodyRef: 5}, {Turn: "t", Scope: "system", BodyRef: 5, Instructions: "override"}} {
		if err := s.Apply(Event{Seq: 6, Type: TypePrompt, Prompt: &p}); err == nil {
			t.Fatalf("invalid reference accepted: %+v", p)
		}
		if s.Prompt != before || s.LastSeq != 5 {
			t.Fatal("invalid reference mutated fold")
		}
	}
}

func nativePromptFixture() *Prompt {
	text := "generated"
	tools := []llm.ToolSpec{{Name: "read", Parameters: json.RawMessage(`{"type":"object"}`)}}
	raw, _ := json.Marshal(tools)
	return &Prompt{
		Turn:         "t",
		Scope:        "system",
		Instructions: "frozen",
		Tools:        tools,
		Native: &NativeContext{
			Through:           2,
			Digest:            Digest([]byte("request")),
			InstructionDigest: Digest([]byte("frozen")),
			ToolsDigest:       Digest(raw),
			Messages: []ContextMessage{
				{Role: llm.User, Text: &text, Attachments: []string{"blob"}},
			},
			MessageCount: 1,
		},
	}
}

func TestNativePromptMetadataIsFrozenAndHashesAreChecked(t *testing.T) {
	p := nativePromptFixture()
	s := fold(
		t,
		Event{Type: TypeSession, Session: &Session{ID: NewID()}},
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}},
		Event{Type: TypePrompt, Prompt: p},
	)
	*p.Native.Messages[0].Text = "changed"
	p.Native.Messages[0].Attachments[0] = "changed"
	p.Tools[0].Parameters[0] = 'x'
	if *s.Prompt.Native.Messages[0].Text != "generated" ||
		s.Prompt.Native.Messages[0].Attachments[0] != "blob" ||
		!json.Valid(s.Prompt.Tools[0].Parameters) {
		t.Fatal("caller mutated frozen capture")
	}
	bad := nativePromptFixture()
	bad.Native.ToolsDigest = Digest([]byte("different"))
	if err := s.Apply(Event{Seq: 4, Type: TypePrompt, Prompt: bad}); err == nil || s.LastSeq != 3 {
		t.Fatal("invalid native hash was accepted or mutated state")
	}
}

func TestForkMaterializesPromptBodiesWithoutRequestMetadata(t *testing.T) {
	id := NewID()
	p := nativePromptFixture()
	source := []Event{
		{Seq: 1, Type: TypeSession, Session: &Session{ID: id}},
		{Seq: 2, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}},
		{Seq: 3, Type: TypePrompt, Prompt: p},
		{
			Seq:    4,
			Type:   TypePrompt,
			Prompt: &Prompt{Turn: "t", Scope: "system", BodyRef: 3, Native: p.Native},
		},
		{
			Seq:     5,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "answer"}},
		},
	}
	copied, err := ForkEvents(source, NewID(), 5)
	if err != nil {
		t.Fatal(err)
	}
	count := 0
	for _, e := range copied {
		if e.Prompt != nil {
			count++
			if e.Prompt.Native != nil || e.Prompt.BodyRef != 0 ||
				e.Prompt.Instructions != "frozen" {
				t.Fatal("fork inherited a source request boundary or lost its definitions")
			}
		}
	}
	if count != 1 || source[3].Prompt.BodyRef != 3 || source[2].Prompt.Native == nil {
		t.Fatal("fork mutated source or dropped prompt history")
	}
}

func TestForkDoesNotExpandMetadataOnlyPromptCaptures(t *testing.T) {
	source := []Event{
		{Seq: 1, Type: TypeSession, Session: &Session{ID: NewID()}},
		{Seq: 2, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}},
		{
			Seq:    3,
			Type:   TypePrompt,
			Prompt: &Prompt{Turn: "t", Scope: "system", Instructions: strings.Repeat("x", 128<<10)},
		},
	}
	for range 600 {
		source = append(
			source,
			Event{
				Seq:    uint64(len(source) + 1),
				Type:   TypePrompt,
				Prompt: &Prompt{Turn: "t", Scope: "system", BodyRef: 3},
			},
		)
	}
	source = append(
		source,
		Event{
			Seq:     uint64(len(source) + 1),
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "answer"}},
		},
	)
	before, _ := json.Marshal(source)
	copied, err := ForkEvents(source, NewID(), uint64(len(source)))
	if err != nil {
		t.Fatal(err)
	}
	after, _ := json.Marshal(copied)
	if len(after) > 2*len(before) {
		t.Fatalf("fork expanded shared prompt bodies: source %d, fork %d", len(before), len(after))
	}
}
