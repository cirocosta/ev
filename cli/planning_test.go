package cli

import (
	"bytes"
	"context"
	"strings"
	"testing"

	"github.com/cirocosta/ev/cli/internal/term"
	"github.com/cirocosta/ev/sdk/go/event"
)

func TestPlanningChoice(t *testing.T) {
	for _, tc := range []struct {
		name string
		args []string
		on   bool
		fail bool
	}{
		{name: "enter", on: true},
		{name: "explicit on", args: []string{"on"}, on: true},
		{name: "off", args: []string{"off"}},
		{name: "unknown", args: []string{"execute"}, fail: true},
		{name: "too many", args: []string{"on", "off"}, fail: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			on, err := planningChoice(tc.args)
			if (err != nil) != tc.fail || on != tc.on {
				t.Fatalf("choice = %v, %v", on, err)
			}
		})
	}
}

func TestPlanningReplayHeaderRetainsDocumentAfterExit(t *testing.T) {
	var out bytes.Buffer
	u := &ui{app: &app{}, editor: term.NewEditor(&out, 100, 0)}
	s := newAttachment(context.Background(), u, parentID, "")
	for _, e := range []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: parentID, Cwd: "/work"}},
		{Seq: 2, Type: event.TypePlanning, Planning: &event.PlanningChange{Enabled: true, Client: "viewer"}},
		{Seq: 3, Type: event.TypePlanning, Planning: &event.PlanningChange{Enabled: false, Client: "viewer"}},
	} {
		if err := s.onEvent(e); err != nil {
			t.Fatal(err)
		}
	}
	s.header()
	for _, want := range []string{".ev.local/plans/" + parentID + ".md", "Plan mode off"} {
		if !strings.Contains(out.String(), want) {
			t.Errorf("missing %q in replay header %q", want, out.String())
		}
	}
}
