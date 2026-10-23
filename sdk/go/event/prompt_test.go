package event

import "testing"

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
