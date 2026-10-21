package term

import (
	"fmt"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

// question prints the questions with numbered options, and keeps them to
// describe the answer.
func (v *View) question(q *event.Question) error {
	v.asked = q
	for i, query := range q.Questions {
		title := fmt.Sprintf("question %d of %d: %s", i+1, len(q.Questions), query.Question)
		if err := v.line(bold, title); err != nil {
			return err
		}
		if query.Hint != "" {
			if err := v.line(grey, "  "+query.Hint); err != nil {
				return err
			}
		}
		if err := v.options(query); err != nil {
			return err
		}
	}
	return nil
}

func (v *View) options(query event.Query) error {
	for i, o := range query.Options {
		text := fmt.Sprintf("  %d. %s", i+1, Sanitize(o.Title))
		if o.Recommended {
			// a suggestion, never a default: Enter alone picks nothing.
			text += " " + v.style(yellow, "(suggested)")
		}
		if o.Description != "" {
			text += " " + v.style(grey, Sanitize(o.Description))
		}
		if _, err := fmt.Fprintln(v.out, text); err != nil {
			return err
		}
	}
	return nil
}

// answer prints one line per reply, or why the question was withdrawn.
func (v *View) answer(a *event.Answer) error {
	q := v.asked
	v.asked = nil
	if len(a.Answers) == 0 || q == nil || q.ID != a.Question {
		return v.line(grey, "not answered: "+a.Reason)
	}
	for i, r := range a.Answers {
		if err := v.line(green, "answered: "+ReplyText(q.Questions[i], r)); err != nil {
			return err
		}
	}
	return nil
}

// ReplyText describes a reply in one line: the chosen titles, then the
// reader's words.
func ReplyText(query event.Query, r event.Reply) string {
	var parts []string
	for _, o := range r.Options {
		if o >= 0 && o < len(query.Options) {
			parts = append(parts, query.Options[o].Title)
		}
	}
	if text := strings.TrimSpace(r.Text); text != "" {
		parts = append(parts, text)
	}
	if len(parts) == 0 {
		return "no answer"
	}
	return strings.Join(parts, "; ")
}
