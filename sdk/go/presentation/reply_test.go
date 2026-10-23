package presentation

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/sdk/go/event"
)

func TestReplyValidationPreservesErrors(t *testing.T) {
	q := event.Query{Options: []event.Option{{Title: "a"}, {Title: "b"}}}
	for _, test := range []struct {
		name    string
		queries []event.Query
		replies []event.Reply
		want    string
	}{
		{"count", []event.Query{q}, nil, "give 1 replies, one per question"},
		{"multiple", []event.Query{q}, []event.Reply{{Options: []int{0, 1}}}, "reply 1: the question allows one option"},
		{"negative", []event.Query{q}, []event.Reply{{Options: []int{-1}}}, "reply 1: option -1 does not exist or repeats"},
		{"missing", []event.Query{q}, []event.Reply{{Options: []int{2}}}, "reply 1: option 2 does not exist or repeats"},
		{"empty", []event.Query{q}, []event.Reply{{}}, ""},
		{"unicode limit", []event.Query{q}, []event.Reply{{Text: strings.Repeat("界", 4000)}}, ""},
	} {
		t.Run(test.name, func(t *testing.T) {
			err := CheckReplies(test.queries, test.replies)
			if err == nil && test.want != "" {
				t.Fatalf("accepted reply; want %q", test.want)
			}
			if err != nil && err.Error() != test.want {
				t.Fatalf("error = %q, want %q", err, test.want)
			}
		})
	}
	q.Multiple = true
	if err := CheckReplies([]event.Query{q}, []event.Reply{{Options: []int{0, 0}}}); err == nil ||
		err.Error() != "reply 1: option 0 does not exist or repeats" {
		t.Fatalf("duplicate error = %v", err)
	}
	want := "reply 1: reply text has 4001 Unicode code points; limit is 4000; shorten this field or put longer context in a file and reference its path"
	if err := CheckReplies(
		[]event.Query{q},
		[]event.Reply{{Text: strings.Repeat("界", 4001)}},
	); err == nil ||
		err.Error() != want {
		t.Fatalf("Unicode error = %v, want %q", err, want)
	}
}
