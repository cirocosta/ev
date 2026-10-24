package agent

import (
	"context"
	"encoding/json"
	"fmt"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/lisp"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// codeMode stays on the loop goroutine: every nested intent is durable before
// approval or execution, and audit results never enter provider context.
func (l *Loop) codeMode(ctx context.Context, h Host, outer llm.ToolCall) (outcome, error) {
	start := time.Now()
	source, err := tool.DecodeCodeMode(outer.Arguments)
	if err != nil {
		return codeInvalid(err), nil
	}
	program, err := lisp.Compile(source)
	if err != nil {
		return codeInvalid(err), nil
	}
	execution := codeExecution{loop: l, host: h, parent: outer.ID}
	output, err := program.Run(ctx, execution.call, lisp.Limits{})
	if execution.fatal != nil {
		return outcome{}, fmt.Errorf("%s: %w", execution.failure(), execution.fatal)
	}
	if len(output) > 64<<10 {
		err = fmt.Errorf("final result exceeds 64 KiB; return a smaller summary")
		output = nil
	}
	o := execution.outcome
	o.text = string(output)
	o.failed = err != nil
	if err != nil {
		// VM diagnostics carry source locations, not successful intermediate results.
		o.text = tool.CapAt(err.Error(), 4096) + "\n" + execution.failure()
	}
	o.text = codeAttachmentNotice(o.text, execution.dropped)
	o.run = &event.Run{Start: start, DurationMS: time.Since(start).Milliseconds()}
	return o, nil
}

func codeInvalid(err error) outcome {
	return outcome{text: tool.CapAt(err.Error(), 4096) + "\n" + codeFailure(0, 0, ""), failed: true}
}

type codeExecution struct {
	loop   *Loop
	host   Host
	parent string
	outcome
	fatal              error
	attachmentBytes    int64
	dropped, completed int
	stopped            string
}

func (e *codeExecution) failure() string {
	return codeFailure(e.nestedCalls, e.completed, e.stopped)
}

func (e *codeExecution) record(message event.Message) error {
	message.ParentCall = e.parent
	if err := e.host.Record(message); err != nil {
		e.fatal = err
		return err
	}
	return nil
}

func (e *codeExecution) call(
	ctx context.Context,
	name string,
	args json.RawMessage,
) (json.RawMessage, error) {
	e.stopped = "unavailable tool"
	if e.loop.Tools.Has(name) {
		e.stopped = name
	}
	if err := e.loop.checkCodeCall(ctx, e.host, name); err != nil {
		return nil, err
	}
	call := llm.ToolCall{ID: event.NewID(), Name: name, Arguments: args}
	intent := event.Message{
		Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{call}},
	}
	intent.MCPCalls = e.loop.mcpCalls(intent.Message)
	if err := e.record(intent); err != nil {
		return nil, err
	}
	e.nestedCalls++
	metadata := tool.CallFrom(ctx)
	metadata.Structured = true
	result := e.loop.invoke(tool.WithCall(ctx, metadata), e.host, call)
	if err := e.result(call, result); err != nil {
		return nil, err
	}
	if err := codeCallError(result); err != nil {
		return nil, err
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	e.stopped = ""
	return codeEnvelope(result)
}

func codeCallError(result outcome) error {
	if result.failed && result.text == deniedActionResult {
		return fmt.Errorf("%s", deniedActionResult)
	}
	if result.failed || result.err != nil {
		return fmt.Errorf("nested tool failed; inspect its audit result before retrying")
	}
	return nil
}

func (e *codeExecution) result(call llm.ToolCall, result outcome) error {
	if !result.failed && result.err == nil {
		e.completed++
		e.planned = e.planned || call.Name == tool.PlanTool
	}
	// Even interruption before execution closes the durable nested intent.
	if result.err != nil {
		result.text, result.failed = result.err.Error(), true
	}
	if err := e.record(event.Message{
		Message: llm.Message{
			Role:        llm.Tool,
			ToolCallID:  call.ID,
			Text:        result.text,
			Attachments: result.attachments,
		},
		Failed:  result.failed,
		Skipped: result.skipped,
		Facts:   result.facts,
		Run:     result.run,
	}); err != nil {
		return err
	}
	var omitted int
	e.attachments, e.attachmentBytes, omitted = codeAttachments(
		e.attachments,
		e.attachmentBytes,
		result.attachments,
	)
	e.dropped += omitted
	return nil
}

func (l *Loop) checkCodeCall(ctx context.Context, h Host, name string) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if h.PendingSteer() {
		return fmt.Errorf("stopped because new user input is waiting; reconsider after reading it")
	}
	if name == tool.CodeModeTool {
		return fmt.Errorf("nested codemode is forbidden")
	}
	if !l.Tools.Has(name) {
		return fmt.Errorf("unknown or unavailable tool; use an advertised tool name")
	}
	return nil
}

// successful output remains JSON unless an attachment-omission notice is appended.
func codeAttachments(
	out []llm.Attachment,
	size int64,
	incoming []llm.Attachment,
) ([]llm.Attachment, int64, int) {
	dropped := 0
	for _, a := range incoming {
		if a.Size < 0 || len(out) >= 32 || a.Size > (8<<20)-size {
			dropped++
			continue
		}
		out = append(out, a)
		size += a.Size
	}
	return out, size, dropped
}

func codeEnvelope(result outcome) (json.RawMessage, error) {
	data := result.data
	if !json.Valid(data) {
		data = nil
	}
	if data == nil && json.Valid([]byte(result.text)) {
		data = json.RawMessage(result.text)
	}
	return json.Marshal(struct {
		Text   string          `json:"text"`
		Failed bool            `json:"failed"`
		Data   json.RawMessage `json:"data"`
	}{result.text, result.failed, data})
}

// codeFailure exposes progress, never successful nested output or evaluator values.
func codeFailure(started, completed int, stopped string) string {
	status := fmt.Sprintf("codemode failed: started=%d completed=%d", started, completed)
	if stopped != "" {
		status += fmt.Sprintf(
			"; stopped/failed tool=%q",
			tool.Cap(stopped[:min(len(stopped), 128)]),
		)
	}
	return status + "; earlier effects remain; do not blindly repeat whole program. Inspect durable tool audits before deciding what to retry."
}

func codeAttachmentNotice(text string, dropped int) string {
	if dropped == 0 {
		return text
	}
	return text + fmt.Sprintf(
		"\n\n[ev: omitted %d attachments: outer result limited to 32 attachments and 8 MiB; invalid sizes are omitted too.]",
		dropped,
	)
}
