package cli

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

func TestListingTitlePolicy(t *testing.T) {
	for _, tt := range []struct {
		info session.Info
		want string
	}{
		{session.Info{Title: "prompt\nsecond", Label: &event.Label{Title: "generated"}}, "generated"},
		{session.Info{Title: "prompt\nsecond", Meta: &event.Meta{Title: &event.Edited{Text: ""}}, Label: &event.Label{Title: "generated"}}, "prompt"},
		{session.Info{Title: "prompt\nsecond"}, "prompt"},
		{session.Info{Title: "prompt", Label: &event.Label{Title: "日\t本\n語"}}, "日 本 語"},
	} {
		var out strings.Builder
		if err := writeSessions(&out, tag("local", []session.Info{tt.info})); err != nil {
			t.Fatal(err)
		}
		if !strings.HasSuffix(out.String(), tt.want+"\n") ||
			strings.Count(out.String(), "\n") != 2 {
			t.Errorf("want title %q: %q", tt.want, out.String())
		}
	}
}
