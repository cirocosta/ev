package attach

import (
	"cmp"
	"fmt"
	"strings"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// handoffTail bounds the recent conversation a handoff carries.
const handoffTail = 6 << 10

// handoff is the bounded context the voice model gets at connect: what
// the session is and where it stands, its plan and goal, and the tail of
// its conversation.
func handoff(s *event.State, label *event.Label, machine string) string {
	var b strings.Builder
	fmt.Fprintf(&b, "Session %s on %s, in %s.\n", event.Short(s.Session.ID),
		cmp.Or(machine, "this machine"), s.Session.Cwd)
	if title := title(s, label); title != "" {
		fmt.Fprintf(&b, "Title: %s\n", title)
	}
	if label != nil {
		fmt.Fprintf(&b, "Summary: %s\nState: %s\n", label.Summary, label.State)
		if label.Next != "" {
			fmt.Fprintf(&b, "Next: %s\n", label.Next)
		}
	}
	if s.Turn != "" {
		b.WriteString("A turn is running now.\n")
	}
	if g := s.Goal; g != nil && g.Status != event.GoalCleared {
		fmt.Fprintf(&b, "Goal (%s): %s\n", g.Status, g.Objective)
	}
	if p := s.Plan; p != nil {
		fmt.Fprintf(&b, "Plan: %s\n", p.Title)
		for _, step := range p.Steps {
			fmt.Fprintf(&b, "- [%s] %s\n", step.Status, step.Text)
		}
	}
	b.WriteString("Recent conversation, as context rather than a new request:\n")
	b.WriteString(recent(s.Messages[s.Compact.Start:], handoffTail))
	return b.String()
}

func title(s *event.State, label *event.Label) string {
	if s.Meta.Title != nil {
		return s.Meta.Title.Text
	}
	if label != nil && label.Title != "" {
		return label.Title
	}
	return s.Title
}

// recent returns the last person and assistant texts within limit bytes,
// oldest first; tool calls, memory, and voice context are left out.
func recent(messages []event.Message, limit int) string {
	var parts []string
	for i := len(messages) - 1; i >= 0 && limit > 16; i-- {
		m := messages[i]
		if m.Text == "" || m.Interrupted || m.Memory != nil || m.Voice || m.Skill != "" ||
			(m.Role != llm.User && m.Role != llm.Assistant) {
			continue
		}
		prefix := string(m.Role) + ": "
		part := prefix + tail(strings.TrimSpace(m.Text), limit-len(prefix)-1) + "\n"
		parts = append(parts, part)
		limit -= len(part)
	}
	var b strings.Builder
	for i := len(parts) - 1; i >= 0; i-- {
		b.WriteString(parts[i])
	}
	return b.String()
}

// tail keeps the last n bytes of s, cut at a rune.
func tail(s string, n int) string {
	s = strings.ToValidUTF8(s, "?")
	if len(s) <= n {
		return s
	}
	i := len(s) - max(n, 0)
	for i < len(s) && !utf8.RuneStart(s[i]) {
		i++
	}
	return s[i:]
}
