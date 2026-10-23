package cli

import (
	"context"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

func TestStatusRejectedBeforeConnecting(t *testing.T) {
	for _, value := range []string{"", "active", "running,", " running"} {
		var out strings.Builder
		code := Run(
			context.Background(),
			[]string{"sessions", "--status", value, "--remote", "missing"},
			IO{Out: &out, Err: &out, Getenv: func(string) string { return "" }},
			"test",
		)
		if code != 2 || !strings.Contains(out.String(), "invalid --status") {
			t.Errorf("%q: exit %d: %s", value, code, out.String())
		}
	}
}

func TestSessionSelectionIndependentAndStable(t *testing.T) {
	rows := []row{
		{
			machine: "one",
			Info: session.Info{
				ID:     "same",
				Status: "running",
				Parent: &event.Parent{Session: "absent"},
			},
		},
		{machine: "two", Info: session.Info{ID: "same", Status: "closed"}},
		{machine: "two", Info: session.Info{ID: "idle", Status: "idle"}},
	}
	for _, tt := range []struct {
		s    sessionSelection
		want int
	}{
		{sessionSelection{}, 3},
		{sessionSelection{statuses: "running,closed", supplied: true}, 2},
		{sessionSelection{statuses: "running,closed", supplied: true, topLevel: true}, 1},
		{sessionSelection{topLevel: true}, 2},
		{sessionSelection{statuses: "question", supplied: true}, 0},
	} {
		got := tt.s.filter(rows)
		if len(got) != tt.want {
			t.Fatalf("%+v: %+v", tt.s, got)
		}
		if len(got) == 1 && got[0].machine != "two" {
			t.Fatalf("wrong row: %+v", got)
		}
	}
}
