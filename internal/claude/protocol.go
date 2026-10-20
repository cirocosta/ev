package claude

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// protocol follows the stream-json frames of one Claude Code run: it
// records what Claude did through the host and answers its control
// requests, approving each tool call through the host.
type protocol struct {
	host      agent.Host
	send      func(any) error
	mu        sync.Mutex
	pending   map[string]context.CancelFunc
	canceled  map[string]bool
	approved  map[string]llm.ToolCall
	seen      map[string]bool
	streamed  map[blockIdentity]string
	blocks    map[string]int
	messageID string
	done      bool
}

type blockIdentity struct {
	message string
	index   int
}

type protocolBlock struct {
	Type      string          `json:"type"`
	ID        string          `json:"id"`
	Name      string          `json:"name"`
	Text      string          `json:"text"`
	Input     json.RawMessage `json:"input"`
	Content   json.RawMessage `json:"content"`
	ToolUseID string          `json:"tool_use_id"`
	IsError   bool            `json:"is_error"`
}

type protocolRequest struct {
	Subtype        string          `json:"subtype"`
	CallbackID     string          `json:"callback_id"`
	ToolUseID      string          `json:"tool_use_id"`
	ToolName       string          `json:"tool_name"`
	Input          json.RawMessage `json:"input"`
	DecisionReason string          `json:"decision_reason"`
}

type protocolFrame struct {
	Type      string          `json:"type"`
	Parent    string          `json:"parent_tool_use_id"`
	UUID      string          `json:"uuid"`
	RequestID string          `json:"request_id"`
	Request   protocolRequest `json:"request"`
	Subtype   string          `json:"subtype"`
	IsError   bool            `json:"is_error"`
	Result    string          `json:"result"`
	Message   struct {
		ID      string          `json:"id"`
		Content []protocolBlock `json:"content"`
	} `json:"message"`
	Event struct {
		Type    string `json:"type"`
		Index   int    `json:"index"`
		Message struct {
			ID string `json:"id"`
		} `json:"message"`
		Delta protocolBlock `json:"delta"`
		Block protocolBlock `json:"content_block"`
	} `json:"event"`
	Usage struct {
		Input   int64 `json:"input_tokens"`
		Output  int64 `json:"output_tokens"`
		Read    int64 `json:"cache_read_input_tokens"`
		Create  int64 `json:"cache_creation_input_tokens"`
		Details struct {
			Thinking int64 `json:"thinking_tokens"`
		} `json:"output_tokens_details"`
	} `json:"usage"`
}

func (p *protocol) consume(ctx context.Context, raw []byte) (bool, llm.Usage, error) {
	var f protocolFrame
	if err := json.Unmarshal(raw, &f); err != nil {
		return false, llm.Usage{}, errors.New("claude returned malformed protocol JSON")
	}
	if p.done || (f.Parent != "" && f.Type != "control_request") {
		return p.done, llm.Usage{}, nil
	}
	if p.seen == nil {
		p.seen = make(map[string]bool)
		p.streamed = make(map[blockIdentity]string)
		p.blocks = make(map[string]int)
	}
	if p.duplicateFrame(f.UUID) {
		return false, llm.Usage{}, nil
	}

	switch f.Type {
	case "stream_event":
		p.stream(f)
	case "assistant", "user":
		return false, llm.Usage{}, p.message(f)
	case "control_request":
		return false, llm.Usage{}, p.control(ctx, f)
	case "control_cancel_request":
		p.cancel(f.RequestID)
	case "result":
		p.done = true
		if f.IsError || f.Subtype != "success" {
			return true, llm.Usage{}, failure(f)
		}
		return true, llm.Usage{
			InputTokens:       f.Usage.Input + f.Usage.Read + f.Usage.Create,
			OutputTokens:      f.Usage.Output,
			CachedInputTokens: f.Usage.Read,
			ReasoningTokens:   f.Usage.Details.Thinking,
		}, nil
	}
	return false, llm.Usage{}, nil
}

// failure describes a failed Claude Code run by its result, which may
// name the cause, such as a prompt that is too long.
func failure(f protocolFrame) error {
	text := strings.TrimSpace(f.Result)
	if len(text) > 200 {
		text = text[:200] + "..."
	}
	if text == "" {
		text = "no reason given"
	}
	return fmt.Errorf(
		"claude turn failed (%s): %s; if the conversation is too long, start a new session, else check claude auth status and retry",
		cmp.Or(f.Subtype, "error"),
		text,
	)
}

func (p *protocol) duplicateFrame(id string) bool {
	if id == "" {
		return false
	}
	key := "frame:" + id
	seen := p.seen[key]
	p.seen[key] = true
	return seen
}

func (p *protocol) stream(f protocolFrame) {
	e := f.Event
	if e.Type == "message_start" {
		p.messageID = e.Message.ID
	}
	if e.Delta.Type == "text_delta" {
		p.host.Text(e.Delta.Text)
		p.streamed[blockIdentity{p.messageID, e.Index}] += e.Delta.Text
	}
	if e.Delta.Type == "thinking_delta" || e.Block.Type == "thinking" {
		p.host.Thinking()
	}
}

func (p *protocol) message(f protocolFrame) error {
	for _, b := range f.Message.Content {
		id := blockIdentity{f.Message.ID, p.blocks[f.Message.ID]}
		p.blocks[f.Message.ID]++
		if err := p.block(f, b, id); err != nil {
			return err
		}
	}
	return nil
}

func (p *protocol) block(f protocolFrame, b protocolBlock, id blockIdentity) error {
	switch {
	case f.Type == "assistant" && b.Type == "text":
		return p.recordText(id, b.Text)
	case f.Type == "assistant" && b.Type == "tool_use":
		if b.ID == "" || p.seen["call:"+b.ID] {
			return nil
		}
		p.seen["call:"+b.ID] = true
		p.host.Activity(b.Name)
		return p.host.Record(
			event.Message{
				Message: llm.Message{
					Role:      llm.Assistant,
					ToolCalls: []llm.ToolCall{{ID: b.ID, Name: b.Name, Arguments: b.Input}},
				},
			},
		)
	case f.Type == "user" && b.Type == "tool_result":
		if b.ToolUseID == "" || p.seen["result:"+b.ToolUseID] {
			return nil
		}
		p.seen["result:"+b.ToolUseID] = true
		return p.host.Record(
			event.Message{
				Message: llm.Message{
					Role:       llm.Tool,
					ToolCallID: b.ToolUseID,
					// cut like a native tool result, so a large output
					// does not crowd the log or the next turn.
					Text: tool.Cap(resultText(b.Content)),
				},
				Failed: b.IsError,
			},
		)
	}
	return nil
}

func (p *protocol) recordText(id blockIdentity, text string) error {
	if text == "" {
		return nil
	}
	streamed := p.streamed[id]
	if strings.HasPrefix(text, streamed) {
		p.host.Text(strings.TrimPrefix(text, streamed))
		p.streamed[id] = ""
	}
	return p.host.Record(event.Message{Message: llm.Message{Role: llm.Assistant, Text: text}})
}

func resultText(raw json.RawMessage) string {
	var text string
	if json.Unmarshal(raw, &text) == nil {
		return text
	}
	var blocks []protocolBlock
	if json.Unmarshal(raw, &blocks) != nil {
		return ""
	}
	var out strings.Builder
	for _, b := range blocks {
		if b.Type == "text" {
			out.WriteString(b.Text)
		}
	}
	return out.String()
}

func (p *protocol) cancel(id string) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.canceled == nil {
		p.canceled = make(map[string]bool)
	}
	p.canceled[id] = true
	if cancel := p.pending[id]; cancel != nil {
		cancel()
	}
}

func (p *protocol) approvalContext(ctx context.Context, id string) (context.Context, func()) {
	ctx, cancel := context.WithCancel(ctx)
	p.mu.Lock()
	if p.pending == nil {
		p.pending = make(map[string]context.CancelFunc)
	}
	p.pending[id] = cancel
	if p.canceled[id] {
		cancel()
	}
	p.mu.Unlock()
	return ctx, func() { p.mu.Lock(); delete(p.pending, id); p.mu.Unlock(); cancel() }
}

func (p *protocol) control(ctx context.Context, f protocolFrame) error {
	r := f.Request
	if r.Subtype == "hook_callback" {
		return p.hook(ctx, f)
	}
	response := map[string]any{"behavior": "deny", "message": "Tool call was not approved by ev."}
	if r.Subtype == "can_use_tool" &&
		sameCall(
			p.approved[r.ToolUseID],
			llm.ToolCall{ID: r.ToolUseID, Name: r.ToolName, Arguments: r.Input},
		) {
		response = map[string]any{"behavior": "allow", "updatedInput": r.Input}
	}
	return p.reply(f.RequestID, response)
}

func sameCall(a, b llm.ToolCall) bool {
	if a.ID == "" || a.ID != b.ID || a.Name != b.Name {
		return false
	}
	var x, y any
	if decodeArguments(a.Arguments, &x) != nil || decodeArguments(b.Arguments, &y) != nil {
		return false
	}
	ax, _ := json.Marshal(x)
	by, _ := json.Marshal(y)
	return string(ax) == string(by)
}

func decodeArguments(raw json.RawMessage, target *any) error {
	decoder := json.NewDecoder(strings.NewReader(string(raw)))
	decoder.UseNumber()
	return decoder.Decode(target)
}

func (p *protocol) hook(ctx context.Context, f protocolFrame) error {
	var input struct {
		Event   string          `json:"hook_event_name"`
		Name    string          `json:"tool_name"`
		Input   json.RawMessage `json:"tool_input"`
		AgentID string          `json:"agent_id"`
	}
	if json.Unmarshal(f.Request.Input, &input) != nil {
		return errors.New("claude returned malformed tool approval; update Claude Code and retry")
	}
	call := llm.ToolCall{ID: f.Request.ToolUseID, Name: input.Name, Arguments: input.Input}
	delete(p.approved, call.ID)
	allow := false
	if f.Request.CallbackID == "ev-before-tool" && input.Event == "PreToolUse" && call.ID != "" &&
		call.Name != "" && call.Name != "Agent" && call.Name != "Task" && input.AgentID == "" &&
		json.Valid(call.Arguments) {
		var err error
		allow, err = p.approve(ctx, f.RequestID, call)
		if err != nil {
			return err
		}
	}
	decision, reason := "deny", "ev denied this tool call; do not retry it unchanged"
	if allow {
		decision, reason = "allow", "approved in ev"
		if p.approved == nil {
			p.approved = make(map[string]llm.ToolCall)
		}
		p.approved[call.ID] = call
	}
	return p.reply(
		f.RequestID,
		map[string]any{
			"hookSpecificOutput": map[string]any{
				"hookEventName":            "PreToolUse",
				"permissionDecision":       decision,
				"permissionDecisionReason": reason,
			},
		},
	)
}

func (p *protocol) approve(ctx context.Context, id string, call llm.ToolCall) (bool, error) {
	approvalCtx, finish := p.approvalContext(ctx, id)
	defer finish()
	if approvalCtx.Err() != nil {
		return false, nil
	}
	allow, err := p.host.Approve(
		approvalCtx,
		call,
		"Claude Code requests permission to run this tool.",
	)
	if errors.Is(err, context.Canceled) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	return allow && approvalCtx.Err() == nil, nil
}

func (p *protocol) reply(id string, response any) error {
	return p.send(
		map[string]any{
			"type": "control_response",
			"response": map[string]any{
				"subtype":    "success",
				"request_id": id,
				"response":   response,
			},
		},
	)
}
