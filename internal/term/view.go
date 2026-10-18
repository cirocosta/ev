// Package term renders sessions in a terminal: a view that turns session
// events into scrollback, and an editor for input.
package term

import (
	"encoding/json"
	"fmt"
	"io"
	"strings"
	"time"

	"github.com/cirocosta/gx/internal/event"
	"github.com/cirocosta/gx/internal/llm"
)

// SGR styles.
const (
	bold   = "1"
	red    = "31"
	green  = "32"
	yellow = "33"
	grey   = "90"
	user   = "38;2;38;38;38;48;2;235;235;235"
)

// View renders session events as lines of scrollback. Persisted and live
// events take the same path, so a replayed session looks like one watched
// live.
type View struct {
	out   io.Writer
	color bool
	// stream writes assistant text as it arrives; otherwise text is shown
	// when its message is complete, rendered as Markdown.
	stream   bool
	markdown func(string) string

	calls    map[string]llm.ToolCall
	lastTime time.Time
	streamed bool
}

// ViewOptions configure a view.
type ViewOptions struct {
	Color bool
	// Stream writes assistant text as it arrives.
	Stream bool
	// Markdown renders a complete assistant message; nil prints it as is.
	Markdown func(string) string
}

// NewView returns a view that writes to out.
func NewView(out io.Writer, o ViewOptions) *View {
	return &View{
		out:      out,
		color:    o.Color,
		stream:   o.Stream,
		markdown: o.Markdown,
		calls:    make(map[string]llm.ToolCall),
	}
}

// Apply renders one event.
func (v *View) Apply(e event.Event) error {
	var err error
	switch e.Type {
	case event.TypeDelta:
		err = v.delta(e.Delta)
	case event.TypeMessage:
		err = v.message(e.Message, e.Time)
	case event.TypeApproval:
		err = v.line(yellow, "approval needed: "+e.Approval.Effect)
	case event.TypeDecision:
		err = v.decision(e.Decision)
	case event.TypeDiscard:
		err = v.line(grey, "input not run ("+e.Discard.Reason+")")
	case event.TypeTurnEnd:
		err = v.turnEnd(e.TurnEnd)
	case event.TypeCompact:
		err = v.line(grey, "earlier conversation compacted")
	case event.TypeClose:
		err = v.line(grey, "session closed")
	}
	if e.Seq != 0 {
		v.lastTime = e.Time
	}
	return err
}

func (v *View) delta(text string) error {
	if !v.stream {
		return nil
	}
	v.streamed = true
	_, err := io.WriteString(v.out, Sanitize(text))
	return err
}

func (v *View) message(m *event.Message, at time.Time) error {
	switch m.Role {
	case llm.User:
		return v.userLine(m.Text)
	case llm.Assistant:
		return v.assistant(m)
	case llm.Tool:
		return v.toolResult(m, at)
	}
	return nil
}

func (v *View) userLine(text string) error {
	_, err := fmt.Fprintf(v.out, "\n%s\n\n", v.style(user, "> "+Sanitize(text)))
	return err
}

func (v *View) assistant(m *event.Message) error {
	for _, call := range m.ToolCalls {
		v.calls[call.ID] = call
	}
	text := strings.TrimSpace(m.Text)
	if v.streamed {
		v.streamed = false
		_, err := io.WriteString(v.out, "\n")
		return err
	}
	if text == "" {
		return nil
	}
	if v.markdown != nil {
		text = v.markdown(text)
	} else {
		text = Sanitize(text)
	}
	if m.Interrupted {
		text += v.style(grey, " [interrupted]")
	}
	_, err := fmt.Fprintf(v.out, "%s\n", strings.TrimRight(text, "\n"))
	return err
}

// toolResult prints one line per tool call: name, outcome, elapsed time,
// and a hint of what it did.
func (v *View) toolResult(m *event.Message, at time.Time) error {
	call := v.calls[m.ToolCallID]
	delete(v.calls, m.ToolCallID)
	status, color := toolStatus(call, m)
	elapsed := ""
	if !v.lastTime.IsZero() {
		elapsed = " | " + roundDuration(at.Sub(v.lastTime))
	}
	line := v.style(bold, call.Name) + " " + v.style(color, "("+status) +
		v.style(grey, elapsed) + v.style(color, ")")
	if hint := callHint(call); hint != "" {
		line += " " + v.style(grey, Sanitize(hint))
	}
	if _, err := fmt.Fprintln(v.out, line); err != nil {
		return err
	}
	if m.Failed {
		return v.preview(m.Text)
	}
	return nil
}

// preview prints the first lines of a failed result.
func (v *View) preview(text string) error {
	lines := strings.Split(strings.TrimSpace(text), "\n")
	for i, l := range lines {
		if i == 3 {
			return v.line(grey, fmt.Sprintf("  + %d more lines", len(lines)-3))
		}
		if err := v.line(grey, "  "+clip(l, 200)); err != nil {
			return err
		}
	}
	return nil
}

func (v *View) decision(d *event.Decision) error {
	switch {
	case d.Approved:
		return v.line(green, "approved")
	case d.Reason != "":
		return v.line(grey, "not approved: "+d.Reason)
	}
	return v.line(red, "denied")
}

func (v *View) turnEnd(end *event.TurnEnd) error {
	switch end.Status {
	case event.Interrupted:
		return v.line(yellow, "interrupted")
	case event.Failed:
		return v.line(red, "error: "+end.Error)
	}
	return nil
}

func (v *View) line(color, text string) error {
	_, err := fmt.Fprintln(v.out, v.style(color, Sanitize(text)))
	return err
}

func (v *View) style(code, text string) string {
	if !v.color || text == "" {
		return text
	}
	return "\x1b[" + code + "m" + text + "\x1b[0m"
}

func toolStatus(call llm.ToolCall, m *event.Message) (string, string) {
	if m.Failed {
		return "failed", red
	}
	if call.Name != "shell" {
		return "done", green
	}
	var observation struct {
		ID       string `json:"id"`
		Running  bool   `json:"running"`
		ExitCode *int   `json:"exit_code"`
	}
	if json.Unmarshal([]byte(m.Text), &observation) != nil || observation.ID == "" {
		return "done", green
	}
	if observation.Running {
		return "running " + observation.ID, yellow
	}
	if observation.ExitCode != nil && *observation.ExitCode != 0 {
		return fmt.Sprintf("exit %d", *observation.ExitCode), red
	}
	return "exit 0", green
}

// callHint summarizes the arguments of a call in one line.
func callHint(call llm.ToolCall) string {
	var args map[string]any
	if json.Unmarshal(call.Arguments, &args) != nil {
		return ""
	}
	for _, key := range []string{"command", "path", "pattern", "query", "id"} {
		if value, ok := args[key].(string); ok && value != "" {
			return clip(strings.Join(strings.Fields(value), " "), 100)
		}
	}
	return ""
}

func roundDuration(d time.Duration) string {
	switch {
	case d < time.Second:
		return d.Round(time.Millisecond).String()
	case d < time.Minute:
		return d.Round(100 * time.Millisecond).String()
	}
	return d.Round(time.Second).String()
}

func clip(text string, n int) string {
	runes := []rune(text)
	if len(runes) <= n {
		return text
	}
	return string(runes[:n]) + "..."
}

// Sanitize removes control sequences from text that came from a model or a
// tool, keeping newlines and tabs, so it cannot drive the terminal.
func Sanitize(text string) string {
	return strings.Map(func(r rune) rune {
		switch {
		case r == '\n' || r == '\t':
			return r
		case r < 0x20 || r == 0x7f || (r >= 0x80 && r < 0xa0):
			return -1
		}
		return r
	}, text)
}
