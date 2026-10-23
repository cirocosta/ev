package event

import (
	"errors"
	"slices"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

// Prompt is the instructions and tool definitions supplied for a turn.
// Scope is system for native providers, or append for ev's Claude additions.
type Prompt struct {
	Turn         string         `json:"turn"`
	Instructions string         `json:"instructions"`
	Scope        string         `json:"scope"`
	Tools        []llm.ToolSpec `json:"tools,omitzero"`
}

// InstructionSource records a successfully loaded instruction file's normalized text.
type InstructionSource struct {
	Path string `json:"path"`
	Text string `json:"text"`
}

func (s *State) applyPrompt(e Event) error {
	p := e.Prompt
	if p == nil || s.Turn == "" || p.Turn != s.Turn {
		return errors.New("prompt requires its active turn")
	}
	if p.Scope != "system" && p.Scope != "append" {
		return errors.New("prompt scope must be system or append")
	}
	frozen := *p
	frozen.Tools = slices.Clone(p.Tools)
	for i := range frozen.Tools {
		frozen.Tools[i].Parameters = slices.Clone(frozen.Tools[i].Parameters)
	}
	s.Prompt = &frozen
	return nil
}
