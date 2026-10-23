package cli

import (
	"strings"
	"testing"

	evapi "github.com/cirocosta/ev/sdk/go/api"
	"github.com/cirocosta/ev/sdk/go/event"
)

func TestListingTitlePolicy(t *testing.T) {
	for _, tt := range []struct {
		info evapi.SessionInfo
		want string
	}{
		{evapi.SessionInfo{Title: "prompt\nsecond", Label: &event.Label{Title: "generated"}}, "generated"},
		{evapi.SessionInfo{Title: "prompt\nsecond", Meta: &event.Meta{Title: &event.Edited{Text: ""}}, Label: &event.Label{Title: "generated"}}, "prompt"},
		{evapi.SessionInfo{Title: "prompt\nsecond"}, "prompt"},
		{evapi.SessionInfo{Title: "prompt", Label: &event.Label{Title: "日\t本\n語"}}, "日 本 語"},
	} {
		var out strings.Builder
		if err := writeSessions(&out, tag("local", []evapi.SessionInfo{tt.info})); err != nil {
			t.Fatal(err)
		}
		if !strings.HasSuffix(out.String(), tt.want+"\n") ||
			strings.Count(out.String(), "\n") != 2 {
			t.Errorf("want title %q: %q", tt.want, out.String())
		}
	}
}
