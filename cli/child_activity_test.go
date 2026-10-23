package cli

import (
	"bytes"
	"context"
	"strings"
	"testing"

	"github.com/cirocosta/ev/cli/internal/term"
	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestAttachmentLiveChildActivity(t *testing.T) {
	var out bytes.Buffer
	u := &ui{app: &app{}, editor: term.NewEditor(&out, 80, 0)}
	s := newAttachment(context.Background(), u, parentID, "")
	s.live = true
	if err := s.onEvent(event.Event{
		Type: event.TypeChildActivity,
		ChildActivity: &event.ChildActivity{
			Child: childID, Machine: "xps", Tool: "shell", Hint: "go test ./...",
		},
	}); err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"subagent 9c0d11aa2b3c on xps: shell", "(done)", "go test ./..."} {
		if !strings.Contains(out.String(), want) {
			t.Fatalf("interactive output %q missing %q", out.String(), want)
		}
	}
	if len(s.replay) != 0 {
		t.Fatal("live activity was buffered for replay")
	}
}

func TestAskChildActivityStaysOnStderr(t *testing.T) {
	var stdout, stderr bytes.Buffer
	a := &app{io: IO{Out: &stdout, Err: &stderr}}
	view := term.NewView(a.io.Err, term.ViewOptions{})
	answer := event.Event{Type: event.TypeMessage, Message: &event.Message{
		Role: llm.Assistant, Text: "the answer",
	}}
	if err := a.askEvent(context.Background(), nil, parentID, "input", view, answer); err != nil {
		t.Fatal(err)
	}
	activity := event.Event{Type: event.TypeChildActivity, ChildActivity: &event.ChildActivity{
		Child: childID, Machine: "xps", Tool: "shell", Hint: "go test ./...", Failed: true,
	}}
	if err := a.askEvent(context.Background(), nil, parentID, "input", view, activity); err != nil {
		t.Fatal(err)
	}
	if got := stdout.String(); got != "the answer\n" {
		t.Fatalf("stdout = %q; want only the answer", got)
	}
	if got, want := stderr.String(), "subagent 9c0d11aa2b3c on xps: shell (failed) go test ./...\n"; got != want {
		t.Fatalf("stderr = %q, want %q", got, want)
	}
}
