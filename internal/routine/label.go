package routine

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// Label is the routine that labels sessions: it reads a session's log and
// asks a model for a title, a description, a summary, a state, and what
// is left. It runs while a session works, so the label follows it. It
// writes only its results: a title or description a person set lives in
// the log as a meta event, which listings prefer and the label never
// replaces.
type Label struct {
	// Dir holds the session logs.
	Dir string
	// Provider returns the model that writes labels; a cheap one does.
	Provider func() (llm.Provider, error)
	// Since limits labelling to sessions that changed this recently.
	Since time.Duration
	// Now returns the time; nil means time.Now.
	Now func() time.Time
}

// LabelName names the label routine and its results.
const LabelName = "label"

const (
	// digestBytes bounds what a model reads of one session.
	digestBytes = 12_000
	// partBytes bounds one message or tool call in the digest.
	partBytes = 600
	// maxLog bounds the log read; a longer one is read from its end.
	maxLog = 8 << 20
)

const labelInstructions = `You label sessions of ev, a coding agent, so a person can tell many sessions apart at a glance.
You read a digest of one session: what the person asked, what the agent said and did, and how turns ended.
Reply with only a JSON object, no prose and no code fence:
{"title": "...", "description": "...", "summary": "...", "state": "...", "next": "..."}
- title: at most 6 words naming the work, in sentence case (only the first word and names capitalized), like a commit subject; no trailing period.
- description: one or two plain sentences on what the session is for: the goal the person set, not its progress.
- summary: one or two plain sentences recapping what was done so far and the outcome.
- state: "working" if a turn is running, "waiting" if the agent waits for the person (a question, an approval, a review), "done" if the asked work is complete, "blocked" if it failed or cannot go on.
- next: what is left to do, in one short sentence; empty when nothing is.
Use the language of the session. Do not invent facts that the digest does not show.`

// Name implements Routine.
func (l *Label) Name() string { return LabelName }

func (l *Label) now() time.Time {
	if l.Now != nil {
		return l.Now()
	}
	return time.Now()
}

// Targets lists the sessions whose logs changed within l.Since, most
// recently changed first; a log's size is its marker, since logs only
// grow.
func (l *Label) Targets(context.Context) ([]Target, error) {
	logs, err := recentLogs(l.Dir, l.now(), l.Since)
	if err != nil {
		return nil, err
	}
	slices.SortFunc(logs, func(a, b sessionLog) int { return b.changed.Compare(a.changed) })
	targets := make([]Target, len(logs))
	for i, log := range logs {
		targets[i] = Target{ID: log.id, Marker: fmt.Sprint(log.size)}
	}
	return targets, nil
}

// sessionLog is a session's log file, as its directory lists it.
type sessionLog struct {
	id      string
	size    int64
	changed time.Time
}

// recentLogs lists the session logs in dir that changed within since of
// now.
func recentLogs(dir string, now time.Time, since time.Duration) ([]sessionLog, error) {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return nil, err
	}
	var logs []sessionLog
	for _, entry := range entries {
		id, ok := strings.CutSuffix(entry.Name(), ".jsonl")
		if !ok || !event.ValidID(id) {
			continue
		}
		info, err := entry.Info()
		if err != nil || now.Sub(info.ModTime()) > since {
			continue
		}
		logs = append(logs, sessionLog{id: id, size: info.Size(), changed: info.ModTime()})
	}
	return logs, nil
}

// Run labels one session.
func (l *Label) Run(ctx context.Context, target Target, previous *Result) (json.RawMessage, error) {
	events, err := readLog(filepath.Join(l.Dir, target.ID+".jsonl"))
	if err != nil {
		return nil, err
	}
	digest := Digest(events)
	if digest == "" {
		return nil, errors.New("nothing to label yet")
	}
	prompt := "Session digest:\n\n" + digest
	if previous != nil && len(previous.Data) > 0 {
		prompt += "\n\nThe label so far, to keep where it still holds:\n" + string(previous.Data)
	}
	provider, err := l.Provider()
	if err != nil {
		return nil, err
	}
	response, err := provider.Complete(ctx, llm.Request{
		Instructions: labelInstructions,
		Messages:     []llm.Message{{Role: llm.User, Text: prompt}},
	}, nil)
	if err != nil {
		return nil, err
	}
	label, err := ParseLabel(response.Message.Text)
	if err != nil {
		return nil, err
	}
	return json.Marshal(label)
}

// ParseLabel reads a label from a model's reply, which may wrap the JSON
// in a code fence or prose.
func ParseLabel(text string) (event.Label, error) {
	start, end := strings.Index(text, "{"), strings.LastIndex(text, "}")
	if start < 0 || end < start {
		return event.Label{}, fmt.Errorf("no label in the reply %q", clip(text, 200))
	}
	var label event.Label
	if err := json.Unmarshal([]byte(text[start:end+1]), &label); err != nil {
		return event.Label{}, fmt.Errorf("unreadable label: %w", err)
	}
	label.Title = strings.TrimSuffix(strings.TrimSpace(label.Title), ".")
	label.Description = strings.TrimSpace(label.Description)
	label.Summary = strings.TrimSpace(label.Summary)
	label.Next = strings.TrimSpace(label.Next)
	switch label.State {
	case event.LabelWorking, event.LabelWaiting, event.LabelDone, event.LabelBlocked:
	default:
		return event.Label{}, fmt.Errorf("unknown label state %q", label.State)
	}
	if label.Title == "" {
		return event.Label{}, errors.New("the label has no title")
	}
	return label, nil
}

// readLog reads the events of a log, from its last maxLog bytes when it
// is longer; a partial first line is skipped.
func readLog(path string) ([]event.Event, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer func() { _ = file.Close() }()
	stat, err := file.Stat()
	if err != nil {
		return nil, err
	}
	skipFirst := false
	if stat.Size() > maxLog {
		if _, err := file.Seek(stat.Size()-maxLog, 0); err != nil {
			return nil, err
		}
		skipFirst = true
	}
	scanner := bufio.NewScanner(file)
	scanner.Buffer(nil, maxLog)
	var events []event.Event
	for scanner.Scan() {
		if skipFirst {
			skipFirst = false
			continue
		}
		var e event.Event
		if json.Unmarshal(scanner.Bytes(), &e) == nil {
			events = append(events, e)
		}
	}
	return events, scanner.Err()
}

// Digest writes what a session did in a few lines a model can read: each
// prompt, answer, tool call, approval, and turn end, clipped. A long
// session keeps its first prompt and its most recent lines.
func Digest(events []event.Event) string {
	var lines []string
	running := false
	for _, e := range events {
		switch {
		case e.Session != nil:
			lines = append(lines, "directory: "+e.Session.Cwd)
		case e.TurnStart != nil:
			running = true
		case e.TurnEnd != nil:
			running = false
			line := "turn ended: " + e.TurnEnd.Status
			if e.TurnEnd.Error != "" {
				line += " (" + clip(e.TurnEnd.Error, partBytes) + ")"
			}
			lines = append(lines, line)
		case e.Approval != nil:
			lines = append(
				lines,
				"asked approval: "+e.Approval.Tool+" "+clip(e.Approval.Effect, partBytes),
			)
		case e.Decision != nil:
			lines = append(
				lines,
				fmt.Sprintf("approval answered: approved=%v", e.Decision.Approved),
			)
		case e.Discard != nil:
			lines = append(lines, "dropped input: "+clip(e.Discard.Reason, partBytes))
		case e.Message != nil:
			lines = append(lines, messageLines(e.Message)...)
		}
	}
	if running {
		lines = append(lines, "a turn is running now")
	}
	return fit(lines, digestBytes)
}

func messageLines(m *event.Message) []string {
	var lines []string
	switch {
	case m.Memory != nil:
		// what ev showed the model of its memory says nothing new.
	case m.Skill != "":
		// skill text is context, not words of the person.
	case m.Delegation != "":
		lines = append(lines, "subagent result: "+clip(m.Text, partBytes))
	case m.Role == llm.User:
		lines = append(lines, "person: "+clip(m.Text, partBytes))
	case m.Role == llm.Assistant:
		if strings.TrimSpace(m.Text) != "" {
			lines = append(lines, "agent: "+clip(m.Text, partBytes))
		}
		for _, call := range m.ToolCalls {
			lines = append(lines, "tool "+call.Name+": "+clip(string(call.Arguments), 200))
		}
	case m.Role == llm.Tool:
		if m.Failed {
			lines = append(lines, "tool failed: "+clip(m.Text, 200))
		}
	}
	return lines
}

// fit joins lines within limit bytes, keeping the first two lines, which
// name the directory and the first prompt, and as many of the last as fit.
func fit(lines []string, limit int) string {
	text := strings.Join(lines, "\n")
	if len(text) <= limit || len(lines) <= 2 {
		return text
	}
	head := lines[:2]
	size := len(strings.Join(head, "\n")) + len("\n...\n")
	start := len(lines)
	for start > 2 && size+len(lines[start-1])+1 <= limit {
		start--
		size += len(lines[start]) + 1
	}
	return strings.Join(head, "\n") + "\n...\n" + strings.Join(lines[start:], "\n")
}

// clip shortens text to about n bytes on one line.
func clip(text string, n int) string {
	text = strings.Join(strings.Fields(text), " ")
	if len(text) <= n {
		return text
	}
	return clipBytes(text, n) + "..."
}
