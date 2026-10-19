package session

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestPendingVoicePrecedesIdleDelegationContinuation(t *testing.T) {
	d := newRecoveryDelegate()
	h := newHarnessWith(
		t,
		d,
		call(tool.SubagentTool, `{"task":"work"}`),
		say("scheduled"),
		say("received"),
		say("again"),
	)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "mac", event.Queue, "delegate")
	o := awaitObservation(t, d)
	await(t, sub, event.TypeTurnEnd)
	for _, v := range []event.Voice{
		{Action: event.VoiceStart},
		{Action: event.VoiceUtterance, Role: event.VoiceUser, Text: "check the tests too"},
		{Action: event.VoiceEnd},
	} {
		if err := s.Voice("mac", v); err != nil {
			t.Fatal(err)
		}
	}
	idle := s.snapshot()
	if queue := idle.Queue(); len(queue) != 0 {
		t.Fatalf("unexpected queued input: %+v", queue)
	}
	o.release <- tool.Result{Text: "child finished", Facts: &event.Facts{Subagent: &event.SubagentFacts{Status: event.Done}}}
	end := await(t, sub, event.TypeTurnEnd).TurnEnd
	if end.Status != event.Done || end.Error != "" {
		t.Fatalf("continuation failed: %+v", end)
	}
	messages := h.model.request(2).Messages
	if len(messages) < 2 {
		t.Fatalf("conversation = %+v", messages)
	}
	voice, result := messages[len(messages)-2], messages[len(messages)-1]
	if voice.Role != llm.User || voice.Text != event.VoiceHeader+"user: check the tests too\n" ||
		result.Role != llm.User ||
		!strings.Contains(result.Text, "child finished") {
		t.Fatalf("voice must precede child result: %+v", messages)
	}
	state := s.snapshot()
	if len(state.Delegations) != 1 || !state.Delegations[0].Delivered ||
		state.VoiceContext() != "" {
		t.Fatalf("context not consumed: %+v", state)
	}
	submit(t, s, "mac", event.Queue, "more")
	await(t, sub, event.TypeTurnEnd)
	if n := strings.Count(fmtMessages(h.model.request(3).Messages), event.VoiceHeader); n != 1 {
		t.Fatalf("voice context delivered %d times", n)
	}
}
