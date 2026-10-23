// Package term renders sessions in a terminal: a view that turns session
// events into scrollback, and an editor for input.
package term

import (
	"encoding/json"
	"fmt"
	"io"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/charmbracelet/x/ansi"

	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
	"github.com/cirocosta/ev/sdk/go/presentation"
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
	out      io.Writer
	color    bool
	markdown func(string) string

	calls    map[string]llm.ToolCall
	lastTime time.Time
	// steps are the step texts of the plan last printed in full.
	steps string
	// asked is the question that waits for an answer, nil when none does.
	asked *event.Question
	// streamed is the text the model streams; streaming is set while the
	// live region shows it.
	streamed  event.Streamed
	streaming bool
	// spoken holds the human transcript of voice inputs by input id, so
	// that a delegation shows as what the person said.
	spoken map[string]string
}

// ViewOptions configure a view.
type ViewOptions struct {
	Color bool
	// Markdown renders a complete assistant message; nil prints it as is.
	Markdown func(string) string
}

// NewView returns a view that writes to out.
func NewView(out io.Writer, o ViewOptions) *View {
	return &View{
		out:      out,
		color:    o.Color,
		markdown: o.Markdown,
		calls:    make(map[string]llm.ToolCall),
		spoken:   make(map[string]string),
	}
}

// Apply renders one event.
func (v *View) Apply(e event.Event) error {
	if v.streamed.Apply(e) {
		if err := v.stream(); err != nil {
			return err
		}
	}
	var err error
	switch e.Type {
	case event.TypePlanning:
		if e.Planning.Enabled {
			err = v.line(grey, "Plan mode on")
		} else {
			err = v.line(grey, "Plan mode off")
		}
	case event.TypeStatus:
		err = v.compactionStatus(e.Status)
	case event.TypeLive:
		err = v.compactionStatus(&e.Live.Status)
	case event.TypeDelegation:
		err = v.delegation(e.Delegation)
	case event.TypeChildActivity:
		err = v.childActivity(e.ChildActivity)
	case event.TypeMessage:
		err = v.message(e.Message, e.Time)
	case event.TypeApproval:
		err = v.line(yellow, "approval needed: "+e.Approval.Effect)
	case event.TypeDecision:
		err = v.decision(e.Decision)
	case event.TypeQuestion:
		err = v.question(e.Question)
	case event.TypeAnswer:
		err = v.answer(e.Answer)
	case event.TypeDiscard:
		err = v.line(grey, "input not run ("+e.Discard.Reason+")")
	case event.TypeTurnEnd:
		err = v.turnEnd(e.TurnEnd)
	case event.TypeCompact:
		err = v.line(grey, "earlier conversation compacted")
	case event.TypeClose:
		err = v.line(grey, "session closed")
	case event.TypeInput:
		if voice := e.Input.Voice; voice != nil {
			v.spoken[e.Input.ID] = voice.Human
		}
	case event.TypeVoice:
		err = v.voice(e.Voice)
	}
	if e.Seq != 0 {
		v.lastTime = e.Time
	}
	return err
}

func (v *View) message(m *event.Message, at time.Time) error {
	switch {
	case m.Memory != nil:
		return v.line(grey, recallLine(m.Memory))
	case m.Skill != "":
		return v.line(grey, "loaded skill: "+m.Skill)
	case m.Voice:
		return v.line(grey, "voice discussion added to the context")
	case m.Planning:
		return v.line(grey, "planning guidance updated")
	case m.Role == llm.User && v.spoken[m.Input] != "":
		human := v.spoken[m.Input]
		delete(v.spoken, m.Input)
		return v.userLine("(voice) "+human, nil)
	case m.Delegation != "":
		if err := v.line(grey, "subagent result "+oneLine(event.Short(m.Delegation))); err != nil {
			return err
		}
		return v.line(grey, m.Text)
	case m.Role == llm.User:
		return v.userLine(m.Text, m.Attachments)
	case m.Role == llm.Assistant:
		return v.assistant(m)
	case m.Role == llm.Tool:
		if m.Facts != nil && m.Facts.Plan != nil && !m.Failed {
			delete(v.calls, m.ToolCallID)
			return v.plan(m.Facts.Plan)
		}
		return v.toolResult(m, at)
	}
	return nil
}

func (v *View) userLine(text string, attachments []llm.Attachment) error {
	var images strings.Builder
	for _, a := range attachments {
		images.WriteString("\n" + v.style(grey, "  "+attachmentLabel(a)))
	}
	_, err := fmt.Fprintf(v.out, "\n%s%s\n\n", v.style(user, "> "+Sanitize(text)), images.String())
	return err
}

// attachmentLabel names an image a user sent, with its size.
func attachmentLabel(a llm.Attachment) string {
	return fmt.Sprintf("[image: %s, %s]", Sanitize(a.Name), size(a.Size))
}

// size writes a byte count as a reader would, such as 820 KB or 1.2 MB.
func size(n int64) string {
	switch {
	case n >= 1<<20:
		return fmt.Sprintf("%.1f MB", float64(n)/(1<<20))
	case n >= 1<<10:
		return fmt.Sprintf("%d KB", (n+512)>>10)
	default:
		return fmt.Sprintf("%d B", n)
	}
}

func (v *View) assistant(m *event.Message) error {
	for _, call := range m.ToolCalls {
		v.calls[call.ID] = call
	}
	text := strings.TrimSpace(Unmark(m.Text, m.Marks))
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
	_, err := fmt.Fprintf(v.out, "\n%s\n\n", strings.TrimRight(text, "\n"))
	if err != nil {
		return err
	}
	return nil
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
	line := v.style(bold, Sanitize(call.Name)) + " " + v.style(color, "("+status) +
		v.style(grey, elapsed) + v.style(color, ")")
	if hint := presentation.CallHint(call); hint != "" {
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

// plan prints a plan as a checklist when its steps change, and as one
// line of progress when only their status does.
func (v *View) plan(p *event.Plan) error {
	done, total, current := p.Progress()
	head := v.style(bold, "plan") + " " + oneLine(p.Title) +
		v.style(grey, fmt.Sprintf(" (%d/%d)", done, total))
	texts := make([]string, len(p.Steps))
	for i, step := range p.Steps {
		texts[i] = step.Text
	}
	if steps := strings.Join(texts, "\n"); steps != v.steps {
		v.steps = steps
		return v.checklist(head, p.Steps)
	}
	if done < total && current != "" {
		head += v.style(grey, " now: "+oneLine(current))
	}
	_, err := fmt.Fprintln(v.out, head)
	return err
}

func (v *View) checklist(head string, steps []event.Step) error {
	var out strings.Builder
	out.WriteString(head + "\n")
	for _, step := range steps {
		mark, color := "[ ]", grey
		switch step.Status {
		case event.StepDone:
			mark, color = "[x]", green
		case event.StepInProgress:
			mark, color = "[>]", yellow
		}
		out.WriteString("  " + v.style(color, mark) + " " + oneLine(step.Text) + "\n")
	}
	_, err := io.WriteString(v.out, out.String())
	return err
}

// preview prints the first lines of a failed result.
func (v *View) preview(text string) error {
	text = strings.TrimSpace(text)
	for i := 0; ; i++ {
		line, rest, more := strings.Cut(text, "\n")
		if err := v.line(grey, "  "+clip(line, 200)); err != nil {
			return err
		}
		if !more {
			return nil
		}
		if i == 2 {
			return v.line(grey, fmt.Sprintf("  + %d more lines", strings.Count(rest, "\n")+1))
		}
		text = rest
	}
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
		text := "error: " + end.Error
		if end.Reason == event.ReasonCompaction {
			text += "\nHistory is preserved. Send a new message to resume from where you stopped."
		}
		return v.line(red, text)
	}
	return nil
}

// voice prints a voice attachment's start and end and its spoken lines,
// quieter than typed input.
func (v *View) voice(e *event.Voice) error {
	switch {
	case e.Action == event.VoiceStart:
		return v.line(grey, "voice started")
	case e.Action == event.VoiceEnd:
		return v.line(grey, "voice ended")
	case e.Role == event.VoiceUser:
		return v.line(grey, "  you said: "+strings.TrimSpace(e.Text))
	}
	return v.line(grey, "  voice: "+strings.TrimSpace(e.Text))
}

func (v *View) line(color, text string) error {
	_, err := fmt.Fprintln(v.out, v.style(color, Sanitize(text)))
	return err
}

func (v *View) style(code, text string) string {
	if !v.color || text == "" {
		return text
	}
	return sgr(code, text)
}

// shellObservation decodes only the process status shown by the terminal.
type shellObservation struct {
	ID       string `json:"id"`
	Running  bool   `json:"running"`
	ExitCode *int   `json:"exit_code"`
}

func toolStatus(call llm.ToolCall, m *event.Message) (string, string) {
	if m.Failed {
		return "failed", red
	}
	if m.Skipped {
		return "skipped: new input", grey
	}
	if call.Name != "shell" && call.Name != tool.ExperimentTool {
		return "done", green
	}
	var observation shellObservation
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
	for i := range text {
		if n == 0 {
			return string([]rune(text[:i])) + "..."
		}
		n--
	}
	return text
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

// streamTail is how much of the streamed text the live region keeps; it
// shows only the last rows that fit.
const streamTail = 8 << 10

// stream shows the end of the streamed text in the live region, wrapped
// to the terminal, or clears it when the text cleared. The assistant
// message then prints the final text to the scrollback.
func (v *View) stream() error {
	live, ok := v.out.(interface {
		SetLatest(string)
		Width() int
	})
	if !ok {
		return nil
	}
	text := v.streamed.Text
	if text == "" {
		if v.streaming {
			v.streaming = false
			live.SetLatest("")
		}
		return nil
	}
	if !v.streaming {
		v.streaming = true
	}
	live.SetLatest(ansi.Wrap(Sanitize(tail(text)), max(live.Width()-1, 1), ""))
	return nil
}

// tail returns the end of text from the first line that starts in its
// last streamTail bytes, or from a rune boundary when no line does.
func tail(text string) string {
	if len(text) <= streamTail {
		return text
	}
	text = text[len(text)-streamTail:]
	if i := strings.IndexByte(text, '\n'); i >= 0 {
		return text[i+1:]
	}
	for text != "" && !utf8.RuneStart(text[0]) {
		text = text[1:]
	}
	return text
}

// Close finishes rendering when detaching or switching sessions.
func (v *View) Close() error { return nil }

// childActivity deliberately does not touch the parent's calls or clock.
func (v *View) childActivity(a *event.ChildActivity) error {
	if a == nil {
		return nil
	}
	status, color := "done", green
	if a.Failed {
		status, color = "failed", red
	}
	label := "subagent " + oneLine(event.Short(a.Child)) +
		" on " + oneLine(a.Machine) + ": " + oneLine(a.Tool)
	text := v.style(bold, label) + " " + v.style(color, "("+status+")")
	if a.Hint != "" {
		text += " " + v.style(grey, oneLine(a.Hint))
	}
	if v.color {
		text = strings.ReplaceAll(text, "\x1b[1m", "\x1b[2m")
		text = strings.ReplaceAll(text, "\x1b[0m", "\x1b[0;2m")
		text = "\x1b[2m" + text + "\x1b[0m"
	}
	_, err := fmt.Fprintln(v.out, text)
	return err
}

// recallLine says what a memory message showed the model.
func recallLine(r *event.Recall) string {
	noun := "facts"
	if len(r.Facts) == 1 {
		noun = "fact"
	}
	text := fmt.Sprintf("recalled %d %s from memory", len(r.Facts), noun)
	if n := len(r.Forgotten); n > 0 {
		text += fmt.Sprintf(", %d forgotten since", n)
	}
	return text
}

func (v *View) delegation(d *event.Delegation) error {
	if d == nil {
		return nil
	}
	if d.Action == "pause" {
		return v.line(grey, "autonomous continuation paused")
	}
	label := "subagent " + oneLine(event.Short(d.Child))
	if d.Machine != "" {
		label += " on " + oneLine(d.Machine)
	}
	return v.line(grey, label+": "+oneLine(d.Status))
}

func (v *View) compactionStatus(status *event.Status) error {
	if status == nil || status.Compaction == nil {
		return nil
	}
	p := status.Compaction
	text := fmt.Sprintf(
		"compacting: %s, attempt %d/4, elapsed %s",
		p.Phase,
		p.Attempt,
		time.Since(p.Started).Round(time.Second),
	)
	if p.Phase == "retrying" {
		text += fmt.Sprintf(", retry %d/3: %s", p.Attempt, p.Error)
	}
	return v.line(grey, text)
}
