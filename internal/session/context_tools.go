package session

import (
	"encoding/json"
	"errors"
	"strings"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func jsonDigest(v any) string {
	data, _ := json.Marshal(v)
	return event.Digest(data)
}

func publicMessage(m llm.Message) llm.Message { m.Replay = nil; return m }

// nativeContext describes the actual prepared request; Prompt owns its definitions.
// The caller holds the session lock and supplies the turn's frozen settings.
func (s *Session) nativeContext(request llm.Request, settings event.Settings) *event.NativeContext {
	manifest := &event.NativeContext{
		Provider: settings.Provider,
		Model:    settings.Model,
		Through:  s.state.LastSeq,
		Digest: jsonDigest(struct {
			Instructions string
			Messages     []llm.Message
			Tools        []llm.ToolSpec
		}{request.Instructions, request.Messages, request.Tools}),
		InstructionDigest: event.Digest(
			[]byte(request.Instructions),
		),
		ToolsDigest:       jsonDigest(request.Tools),
		MessageCount:      len(request.Messages),
		Omitted:           max(0, len(request.Messages)-100),
		Compacted:         s.state.Compact.Start,
		InstructionLabels: capturedInstructionLabels(request.Instructions),
	}
	manifest.Messages = contextMessageSources(s.events, request.Messages[manifest.Omitted:])
	for _, m := range request.Messages {
		manifest.Replay = manifest.Replay || m.Replay != nil
	}
	return manifest
}

func capturedInstructionLabels(text string) []string {
	var paths []string
	for _, line := range strings.Split(text, "\n") {
		if path, ok := strings.CutPrefix(
			line,
			"Instructions from ",
		); ok &&
			strings.HasSuffix(path, ":") {
			paths = append(paths, strings.TrimSuffix(path, ":"))
		}
	}
	return paths
}

func contextMessageSources(events []event.Event, messages []llm.Message) []event.ContextMessage {
	// Reverse matching chooses the retained suffix for repeated public text.
	index := len(events) - 1
	out := make([]event.ContextMessage, len(messages))
	for i := len(messages) - 1; i >= 0; i-- {
		item, found := contextMessageSource(events[:index+1], messages[i])
		if found >= 0 {
			index = found - 1
		}
		out[i] = item
	}
	return out
}

func contextMessageSource(events []event.Event, m llm.Message) (event.ContextMessage, int) {
	item := event.ContextMessage{
		Role:   m.Role,
		Origin: "generated",
		Digest: jsonDigest(publicMessage(m)),
		Bytes:  len(m.Text),
	}
	for _, a := range m.Attachments {
		item.Attachments = append(item.Attachments, a.Ref)
	}
	for j := len(events) - 1; j >= 0; j-- {
		source := events[j].Message
		if source == nil || jsonDigest(publicMessage(source.Message)) != item.Digest {
			continue
		}
		item.Seq, item.Origin = events[j].Seq, messageOrigin(source)
		item.Memory = recalledIDs(source)
		return item, j
	}
	if m.Text != "" {
		text := tool.CapAt(m.Text, 4096)
		item.Text, item.Truncated = &text, len(m.Text) > 4096
	} else if m.Replay != nil {
		item.Origin = "opaque_replay"
	}
	return item, -1
}

func recalledIDs(source *event.Message) []string {
	var ids []string
	if source.Memory != nil {
		for _, f := range source.Memory.Facts {
			ids = append(ids, f.ID)
		}
	}
	return ids
}

func (s *Session) capturedPrompt(capture uint64) (*event.Prompt, uint64, error) {
	if capture == 0 {
		capture = s.state.PromptSeq
	}
	if capture == 0 || capture > uint64(len(s.events)) || s.events[capture-1].Prompt == nil {
		return nil, capture, errors.New("capture must name a recorded prompt of this session")
	}
	prompt := *s.events[capture-1].Prompt
	if prompt.Native == nil {
		return nil, capture, errors.New(
			"no native request metadata; external prompts contain ev additions only",
		)
	}
	if prompt.BodyRef != 0 {
		if prompt.BodyRef >= capture {
			return nil, capture, errors.New("invalid prompt body reference")
		}
		body := s.events[prompt.BodyRef-1].Prompt
		if body == nil || body.BodyRef != 0 || body.Turn != prompt.Turn ||
			body.Scope != prompt.Scope {
			return nil, capture, errors.New("captured prompt definitions are unavailable")
		}
		prompt.Instructions, prompt.Tools = body.Instructions, body.Tools
	}
	return &prompt, capture, nil
}

type contextPage struct {
	Capture        uint64               `json:"capture,omitzero"`
	Manifest       *event.NativeContext `json:"manifest,omitzero"`
	CurrentThrough uint64               `json:"current_through,omitzero"`
	Note           string               `json:"note,omitzero"`
	Text           string               `json:"text,omitzero"`
	Digest         string               `json:"digest,omitzero"`
	Tools          []contextTool        `json:"tools,omitzero"`
	Messages       []contextEntry       `json:"messages,omitzero"`
	Next           uint64               `json:"next_after"`
	More           bool                 `json:"has_more"`
	Omitted        int                  `json:"omitted,omitzero"`
}

func (s *Session) inspectContext(r tool.SessionRequest) (any, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	prompt, capture, err := s.capturedPrompt(r.Capture)
	if err != nil {
		return nil, err
	}
	page, err := s.promptPage(prompt, r)
	page.Capture = capture
	return page, err
}

func (s *Session) promptPage(prompt *event.Prompt, r tool.SessionRequest) (contextPage, error) {
	manifest := prompt.Native
	switch r.Section {
	case "", "overview":
		summary := *manifest
		summary.Messages = nil
		return contextPage{
			Manifest:       &summary,
			CurrentThrough: s.state.LastSeq,
			Note:           "prepared before the captured native request; later events excluded; reasoning/replay bodies unavailable; instruction_labels are text headers, not verified file reads",
		}, nil
	case "instructions":
		return instructionPage(prompt.Instructions, manifest.InstructionDigest, r.After), nil
	case "tools":
		return contextToolPage(prompt.Tools, r), nil
	case "messages":
		return s.contextMessagePage(manifest, r)
	default:
		return contextPage{}, errors.New(
			"context section must be overview, instructions, tools or messages",
		)
	}
}

func instructionPage(text, digest string, after uint64) contextPage {
	start := min(after, uint64(len(text)))
	for start < uint64(len(text)) && !utf8.RuneStart(text[start]) {
		start++
	}
	end := min(start+(4<<10), uint64(len(text)))
	for end < uint64(len(text)) && !utf8.RuneStart(text[end]) {
		end--
	}
	return contextPage{
		Text:   text[start:end],
		Next:   end,
		More:   end < uint64(len(text)),
		Digest: digest,
	}
}

type contextTool struct {
	Name        string `json:"name"`
	Description string `json:"description"`
	Parameters  string `json:"parameters"`
	Truncated   bool   `json:"truncated"`
}

func contextToolPage(specs []llm.ToolSpec, r tool.SessionRequest) contextPage {
	start := min(r.After, uint64(len(specs)))
	end := min(start+uint64(pageLimit(r.Limit)), uint64(len(specs)))
	var entries []contextTool
	bytes := 0
	for _, spec := range specs[start:end] {
		name := tool.CapAt(spec.Name, 256)
		desc, parameters := tool.CapAt(
			spec.Description,
			1024,
		), tool.CapAt(
			string(spec.Parameters),
			2048,
		)
		encoded, _ := json.Marshal(contextTool{name, desc, parameters, false})
		if bytes+len(encoded) > 24<<10 {
			break
		}
		entries = append(
			entries,
			contextTool{
				name,
				desc,
				parameters,
				len(name) != len(spec.Name) || len(desc) != len(spec.Description) ||
					len(parameters) != len(spec.Parameters),
			},
		)
		bytes += len(encoded)
	}
	next := start + uint64(len(entries))
	return contextPage{Tools: entries, Next: next, More: next < uint64(len(specs))}
}

type contextEntry struct {
	Source    event.ContextMessage `json:"source"`
	Text      string               `json:"text"`
	ToolCalls []llm.ToolCall       `json:"tool_calls,omitempty"`
	Truncated bool                 `json:"truncated"`
}

func (s *Session) capturedMessage(source event.ContextMessage) (contextEntry, error) {
	item := contextEntry{Source: source}
	// Source metadata must not duplicate generated text in the same page.
	item.Source.Text = nil
	if source.Seq == 0 {
		if source.Text != nil {
			item.Text = tool.CapAt(*source.Text, 3072)
			item.Truncated = source.Truncated || len(*source.Text) > 3072
		}
		return item, nil
	}
	if source.Seq > uint64(len(s.events)) {
		return item, errors.New("captured context source is unavailable")
	}
	message := s.events[source.Seq-1].Message
	if message == nil || jsonDigest(publicMessage(message.Message)) != source.Digest {
		return item, errors.New("captured context source digest mismatch")
	}
	item.Text, item.Truncated = tool.CapAt(message.Text, 3072), len(message.Text) > 3072
	data, _ := json.Marshal(message.ToolCalls)
	if len(data) <= 4096 {
		item.ToolCalls = message.ToolCalls
	} else {
		item.Truncated = true
	}
	return item, nil
}

func (s *Session) contextMessagePage(
	manifest *event.NativeContext,
	r tool.SessionRequest,
) (contextPage, error) {
	start := min(r.After, uint64(len(manifest.Messages)))
	end := min(start+uint64(pageLimit(r.Limit)), uint64(len(manifest.Messages)))
	var entries []contextEntry
	bytes := 0
	for _, source := range manifest.Messages[start:end] {
		item, err := s.capturedMessage(source)
		if err != nil {
			return contextPage{}, err
		}
		data, _ := json.Marshal(item)
		if bytes+len(data) > 24<<10 {
			break
		}
		bytes += len(data)
		entries = append(entries, item)
	}
	next := start + uint64(len(entries))
	return contextPage{
		Messages: entries,
		Next:     next,
		More:     next < uint64(len(manifest.Messages)),
		Omitted:  manifest.Omitted,
	}, nil
}
