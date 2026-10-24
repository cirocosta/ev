// Package tool implements the tools a session offers the model. Every tool
// resolves paths against the session directory and never changes process
// state such as the working directory.
package tool

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"path/filepath"
	"strings"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/mcp"
	"github.com/cirocosta/ev/internal/shell"
)

// maxOutput bounds a tool result; longer results keep their head and tail.
const maxOutput = 64 << 10

// IndependentRead marks reads with no consumable per-resource state.
const IndependentRead = "*"

// Tool is one model-callable tool.
type Tool struct {
	Spec llm.ToolSpec
	// ReadKey opts into overlapping reads: IndependentRead for stateless
	// reads, a resource key for calls that consume that resource's output,
	// or empty for serial work. Equal resource keys must stay in order.
	// Approval effects alone never establish safe concurrency.
	ReadKey func(args json.RawMessage) string
	// Effect describes what a call changes, for an approval prompt. It is
	// nil for tools that only read.
	Effect func(args json.RawMessage) string
	// Run returns the model result and, optionally, facts for clients; a
	// failed call may still return facts and attachments.
	Run func(ctx context.Context, args json.RawMessage) (Result, error)
}

// Result is the outcome of one call: the text and attachments the model
// sees, whether it failed, and facts that only clients see.
type Result struct {
	Text string
	// Data is optional machine-readable output, never a presentation replacement.
	Data        json.RawMessage
	Failed      bool
	Facts       *event.Facts
	Attachments []llm.Attachment
}

// Set is the tools of one session.
type Set struct {
	tools []Tool
	// mcp and mcpTools serve one turn's MCP servers; see WithMCP.
	mcp      *mcp.Manager
	mcpTools []Tool
}

// New returns the tools for a session in dir whose commands run through
// shells. With subagents, the set also offers the subagent and machines
// tools; nil subagents offers neither.
func New(dir string, shells *shell.Manager, subagents Subagents) *Set {
	f := files{dir: dir}
	tools := []Tool{
		shellTool(dir, shells),
		experimentTool(dir, shells),
		f.read(),
		f.write(),
		f.edit(),
		f.glob(),
		f.grep(),
		planTool(),
		browserTool(),
		computerTool(),
		codeModeTool(),
	}
	if subagents != nil {
		tools = append(tools, subagentTool(subagents), machinesTool(subagents))
	}
	return &Set{tools: tools}
}

// Specs describes the tools to the model.
func (s *Set) Specs() []llm.ToolSpec {
	specs := make([]llm.ToolSpec, 0, len(s.tools))
	for _, t := range s.tools {
		specs = append(specs, t.Spec)
	}
	return append(specs, s.mcpSpecs()...)
}

// ReadKey uses the same lookup precedence as execution. Unknown tools and
// MCP calls stay serial; argument-dependent policies validate before opting in.
func (s *Set) ReadKey(call llm.ToolCall) string {
	t, ok := s.find(call.Name)
	if !ok || t.ReadKey == nil {
		return ""
	}
	return t.ReadKey(call.Arguments)
}

func independentRead(json.RawMessage) string { return IndependentRead }

// Effect returns what call would change, or "" when it only reads.
func (s *Set) Effect(call llm.ToolCall) string {
	t, ok := s.find(call.Name)
	if !ok || t.Effect == nil {
		return ""
	}
	return t.Effect(call.Arguments)
}

// Run runs call and returns its result. A failed result is still shown to
// the model.
func (s *Set) Run(ctx context.Context, call llm.ToolCall) Result {
	t, ok := s.find(call.Name)
	if !ok {
		return Result{Text: fmt.Sprintf("error: unknown tool %q", call.Name), Failed: true}
	}
	result, err := t.Run(ctx, call.Arguments)
	if f, ok := errors.AsType[failure](err); ok {
		result.Text = string(f)
	} else if err != nil {
		result.Text = "error: " + err.Error()
	}
	result.Failed = result.Failed || err != nil
	result.Text = Cap(result.Text)
	return result
}

// Has checks execution availability without promoting pending MCP selections.
func (s *Set) Has(name string) bool {
	_, ok := s.find(name)
	return ok
}

func (s *Set) find(name string) (Tool, bool) {
	for _, t := range s.tools {
		if t.Spec.Name == name {
			return t, true
		}
	}
	return s.mcpTool(name)
}

// Cap keeps the head and tail of text longer than the output limit.
func Cap(text string) string {
	return CapAt(text, maxOutput)
}

// CapAt keeps the head and tail of text longer than limit, cut at rune
// boundaries, so that the result fits in limit.
func CapAt(text string, limit int) string {
	if len(text) <= limit {
		return text
	}
	half := (limit - 64) / 2
	head, tail := half, len(text)-half
	for head > 0 && !utf8.RuneStart(text[head]) {
		head--
	}
	for tail < len(text) && !utf8.RuneStart(text[tail]) {
		tail++
	}
	return fmt.Sprintf("%s\n[%d bytes omitted]\n%s", text[:head], tail-head, text[tail:])
}

// decode strictly decodes tool arguments into v.
func decode(args json.RawMessage, v any) error {
	decoder := json.NewDecoder(bytes.NewReader(args))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(v); err != nil {
		return fmt.Errorf("invalid arguments: %w", err)
	}
	return nil
}

// spec builds a tool spec from a JSON schema of the arguments object.
func spec(name, description, properties string, required ...string) llm.ToolSpec {
	schema := fmt.Sprintf(
		`{"type":"object","properties":%s,"required":[%s],"additionalProperties":false}`,
		properties, quoteAll(required),
	)
	return llm.ToolSpec{Name: name, Description: description, Parameters: json.RawMessage(schema)}
}

func quoteAll(names []string) string {
	quoted := make([]string, len(names))
	for i, name := range names {
		quoted[i] = `"` + name + `"`
	}
	return strings.Join(quoted, ",")
}

// Resolve returns path made absolute against dir and cleaned; an empty
// path is dir.
func Resolve(dir, path string) string {
	if path == "" {
		return dir
	}
	if filepath.IsAbs(path) {
		return filepath.Clean(path)
	}
	return filepath.Join(dir, path)
}

// boundedData preserves valid JSON and reports oversize data without changing native output.
func boundedData(data json.RawMessage) json.RawMessage {
	if len(data) > 1<<20 {
		return json.RawMessage(
			`{"error":"structured data exceeds 1 MiB; request a smaller window","truncated":true}`,
		)
	}
	return data
}
