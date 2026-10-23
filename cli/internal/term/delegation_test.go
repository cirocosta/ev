package term

import (
	"bytes"
	"strings"
	"testing"

	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestDelegationLifecycleAndAttributedResult(t *testing.T) {
	var out bytes.Buffer
	v := NewView(&out, ViewOptions{})
	events := []event.Event{
		{
			Type: event.TypeDelegation,
			Delegation: &event.Delegation{
				Action:  "start",
				Child:   "child",
				Machine: "xps\x1b",
				Status:  "starting",
			},
		},
		{
			Type:       event.TypeDelegation,
			Delegation: &event.Delegation{Action: "update", Child: "child", Status: "unreachable"},
		},
		{Type: event.TypeDelegation, Delegation: &event.Delegation{Action: "pause"}},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				Role:       llm.User,
				Delegation: "child",
				Text:       "attributed result\x1b\x07\r\nline two",
			},
		},
	}
	for _, e := range events {
		if err := v.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	got := out.String()
	for _, want := range []string{"subagent child on xps: starting", "subagent child: unreachable", "autonomous continuation paused", "subagent result child", "attributed result", "line two"} {
		if !strings.Contains(got, want) {
			t.Errorf("output %q missing %q", got, want)
		}
	}
	if strings.ContainsAny(got, "\x1b\x07\r") || strings.Contains(got, "> ") {
		t.Fatalf("child result rendered as input or unsafe text: %q", got)
	}
}
