// Package presentation provides portable formatting and input checks for ev clients.
package presentation

import (
	"errors"
	"fmt"
	"unicode/utf8"

	"github.com/cirocosta/ev/sdk/go/event"
)

const maxReplyText = 4000

// CheckReplies accepts one reply per query whose options exist, are not
// repeated, and are at most one where the query allows one.
func CheckReplies(queries []event.Query, replies []event.Reply) error {
	if len(replies) != len(queries) {
		return fmt.Errorf("give %d replies, one per question", len(queries))
	}
	for i, r := range replies {
		if err := checkReply(queries[i], r); err != nil {
			return fmt.Errorf("reply %d: %w", i+1, err)
		}
	}
	return nil
}

func checkReply(q event.Query, r event.Reply) error {
	if len(r.Options) > 1 && !q.Multiple {
		return errors.New("the question allows one option")
	}
	if err := checkText("reply text", r.Text, maxReplyText); err != nil {
		return err
	}
	seen := make(map[int]bool)
	for _, o := range r.Options {
		if o < 0 || o >= len(q.Options) || seen[o] {
			return fmt.Errorf("option %d does not exist or repeats", o)
		}
		seen[o] = true
	}
	return nil
}

func checkText(field, text string, limit int) error {
	count := utf8.RuneCountInString(text)
	if count > limit {
		return fmt.Errorf(
			"%s has %d Unicode code points; limit is %d; shorten this field or put longer context in a file and reference its path",
			field,
			count,
			limit,
		)
	}
	return nil
}
