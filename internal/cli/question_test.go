package cli

import (
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestParseReplyReadsNumbersOrWords(t *testing.T) {
	query := event.Query{Options: []event.Option{{Title: "a"}, {Title: "b"}, {Title: "c"}}}
	multiple := query
	multiple.Multiple = true
	for _, test := range []struct {
		query event.Query
		text  string
		want  event.Reply
		fails bool
	}{
		{query, "2", event.Reply{Options: []int{1}}, false},
		{query, "", event.Reply{}, false},
		{query, "use the 2nd one", event.Reply{Text: "use the 2nd one"}, false},
		{query, "4", event.Reply{}, true},
		{query, "1,3", event.Reply{}, true},
		{multiple, "1, 3", event.Reply{Options: []int{0, 2}}, false},
	} {
		got, err := parseReply(test.query, test.text)
		if (err != nil) != test.fails || got.Text != test.want.Text ||
			!slices.Equal(got.Options, test.want.Options) {
			t.Errorf("%q: got %+v, %v", test.text, got, err)
		}
	}
}
