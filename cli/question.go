package cli

import (
	"fmt"
	"strconv"
	"strings"

	"github.com/cirocosta/ev/sdk/go/event"
	"github.com/cirocosta/ev/sdk/go/presentation"
)

// replies collects the answers to the waiting question, one per Enter,
// and sends them after the last one.
type replies struct {
	question string
	got      []event.Reply
}

// follow starts over when another question waits.
func (r *replies) follow(id string) {
	if r.question != id {
		*r = replies{question: id}
	}
}

// questionPrompt asks for the reply to the next query of the waiting
// question.
func (s *attachment) questionPrompt() string {
	q := s.state.Question
	s.replies.follow(q.ID)
	n := len(s.replies.got)
	hint := "number or words"
	if q.Questions[n].Multiple {
		hint = "numbers like 1,3 or words"
	}
	return fmt.Sprintf("answer %d of %d (%s)> ", n+1, len(q.Questions), hint)
}

// reply takes the draft as the reply to the next query, and sends the
// answer after the last one. A blank draft leaves the query unanswered.
func (s *attachment) reply(text string) {
	q := s.state.Question
	s.replies.follow(q.ID)
	query := q.Questions[len(s.replies.got)]
	r, err := parseReply(query, text)
	if err != nil {
		s.ui.print("ev: %v; your draft is kept\n", err)
		return
	}
	s.ui.editor.SetDraft("")
	s.replies.got = append(s.replies.got, r)
	if len(s.replies.got) < len(q.Questions) {
		s.refresh()
		return
	}
	answer := event.Answer{Question: q.ID, Answers: s.replies.got}
	s.async(
		func() error { return s.ui.target.client.Answer(s.ctx, s.id, answer) },
		func(err error) {
			if err != nil {
				s.ui.print("ev: answer not sent: %v\n", err)
				if s.replies.retry(q.ID) && s.ui.editor.Draft() == "" {
					s.ui.editor.SetDraft(text)
				}
			}
			s.refresh()
		},
	)
}

// parseReply reads option numbers, such as "2" or "1,3", or else takes
// text as the reader's own words.
func parseReply(query event.Query, text string) (event.Reply, error) {
	r, err := readReply(query, text)
	if err != nil {
		return event.Reply{}, err
	}
	if err := presentation.CheckReplies([]event.Query{query}, []event.Reply{r}); err != nil {
		return event.Reply{}, err
	}
	return r, nil
}

func readReply(query event.Query, text string) (event.Reply, error) {
	fields := strings.FieldsFunc(text, func(r rune) bool { return r == ',' || r == ' ' })
	var options []int
	for _, f := range fields {
		n, err := strconv.Atoi(f)
		if err != nil {
			return event.Reply{Text: text}, nil
		}
		if n < 1 || n > len(query.Options) {
			return event.Reply{}, fmt.Errorf("pick options 1 to %d", len(query.Options))
		}
		options = append(options, n-1)
	}
	if len(options) > 1 && !query.Multiple {
		return event.Reply{}, fmt.Errorf("pick one option")
	}
	return event.Reply{Options: options}, nil
}

// retry retains earlier answers and reopens the last draft after a send failure.
func (r *replies) retry(id string) bool {
	if r.question != id || len(r.got) == 0 {
		return false
	}
	r.got = r.got[:len(r.got)-1]
	return true
}
