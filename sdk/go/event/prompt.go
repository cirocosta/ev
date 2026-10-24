package event

import (
	"encoding/json"
	"errors"
	"slices"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

// Prompt records prepared instructions/tools, with optional native request metadata.
// Scope is system for native providers, or append for ev's Claude additions.
type Prompt struct {
	Turn         string         `json:"turn"`
	Instructions string         `json:"instructions"`
	Scope        string         `json:"scope"`
	Tools        []llm.ToolSpec `json:"tools,omitzero"`
	// BodyRef reuses the current full definition event in this turn.
	BodyRef uint64         `json:"body_ref,omitzero"`
	Native  *NativeContext `json:"native,omitzero"`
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
	if err := s.hydratePrompt(&frozen); err != nil {
		return err
	}
	if err := checkNativePrompt(frozen, e.Seq); err != nil {
		return err
	}
	if frozen.BodyRef == 0 {
		frozen.Tools = slices.Clone(frozen.Tools)
		for i := range frozen.Tools {
			frozen.Tools[i].Parameters = slices.Clone(frozen.Tools[i].Parameters)
		}
	}
	frozen.Native = cloneNativeContext(frozen.Native)
	s.Prompt, s.PromptSeq = &frozen, e.Seq
	return nil
}

func (s *State) hydratePrompt(p *Prompt) error {
	if p.BodyRef == 0 {
		return nil
	}
	previous := s.Prompt
	if previous == nil || previous.Turn != p.Turn || previous.Scope != p.Scope ||
		p.Instructions != "" || p.Tools != nil {
		return errors.New("prompt body reference requires the current definitions in its turn")
	}
	body := previous.BodyRef
	if body == 0 {
		body = s.PromptSeq
	}
	if body != p.BodyRef || body == 0 {
		return errors.New("prompt body reference does not match current definitions")
	}
	p.Instructions, p.Tools = previous.Instructions, previous.Tools
	return nil
}

func checkNativePrompt(p Prompt, seq uint64) error {
	n := p.Native
	if n == nil {
		return nil
	}
	tools, _ := json.Marshal(p.Tools)
	if p.Scope != "system" || n.Through >= seq || len(n.Digest) != 64 ||
		n.InstructionDigest != Digest([]byte(p.Instructions)) || n.ToolsDigest != Digest(tools) ||
		len(n.Messages) > 100 || n.Omitted < 0 || n.MessageCount != len(n.Messages)+n.Omitted {
		return errors.New("invalid native prompt request metadata")
	}
	return nil
}

func cloneNativeContext(n *NativeContext) *NativeContext {
	if n == nil {
		return nil
	}
	out := *n
	out.InstructionLabels = slices.Clone(n.InstructionLabels)
	out.Messages = slices.Clone(n.Messages)
	for i := range out.Messages {
		m := &out.Messages[i]
		m.Attachments, m.Memory = slices.Clone(m.Attachments), slices.Clone(m.Memory)
		if m.Text != nil {
			text := *m.Text
			m.Text = &text
		}
	}
	return &out
}
