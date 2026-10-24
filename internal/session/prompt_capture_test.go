package session

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestNativePromptCapturesShareDefinitionsAndPinPages(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	ctx := peerTurn(t, s)
	capture := s.capturePrompt(tool.CallFrom(ctx).Turn, s.snapshot().Session.Settings)
	request := llm.Request{Instructions: "first instructions"}
	if err := capture(agent.PromptCapture{Request: &request}); err != nil {
		t.Fatal(err)
	}
	first := s.snapshot().PromptSeq
	request.Instructions = "second instructions"
	if err := capture(agent.PromptCapture{Request: &request}); err != nil {
		t.Fatal(err)
	}
	second := s.snapshot().PromptSeq
	request.Messages = []llm.Message{{Role: llm.User, Text: "new generated context"}}
	if err := capture(agent.PromptCapture{Request: &request}); err != nil {
		t.Fatal(err)
	}
	latest := s.snapshot()
	if latest.PromptSeq <= second || latest.Prompt.BodyRef != second ||
		latest.Prompt.Native.MessageCount != 1 {
		t.Fatal("unchanged definitions hid the latest request boundary")
	}
	stored := s.events[latest.PromptSeq-1].Prompt
	if stored.Instructions != "" || stored.Tools != nil || stored.BodyRef != second {
		t.Fatal("metadata-only request duplicated definitions")
	}
	for _, tc := range []struct {
		capture uint64
		want    string
	}{{first, "first instructions"}, {second, "second instructions"}, {0, "second instructions"}} {
		page, err := s.inspectContext(
			tool.SessionRequest{Section: "instructions", Capture: tc.capture},
		)
		if err != nil {
			t.Fatal(err)
		}
		data, _ := json.Marshal(page)
		if !strings.Contains(string(data), tc.want) ||
			!strings.Contains(string(data), `"capture":`) {
			t.Fatalf("wrong pinned page: %s", data)
		}
	}
	if _, err := s.inspectContext(
		tool.SessionRequest{Section: "overview", Capture: first - 1},
	); err == nil {
		t.Fatal("non-prompt capture accepted")
	}
}
