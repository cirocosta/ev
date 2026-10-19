package session

import (
	"errors"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestAVoiceDelegationIsSentAsTaggedContext(t *testing.T) {
	h := newHarness(t, say("on it"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	voice := &event.VoiceInput{Request: "del_1", Human: "run the tests", Revision: 1}
	input := event.Input{
		ID:    event.NewID(),
		Mode:  event.Steer,
		Text:  "please run tests",
		Voice: voice,
	}
	if err := s.Submit("mac", input); err != nil {
		t.Fatal(err)
	}
	got := await(t, sub, event.TypeInput).Input
	want := voice.Text("please run tests")
	if got.Voice == nil || got.Voice.Request != "del_1" || got.Text != want {
		t.Fatalf("input = %+v", got)
	}
	for _, part := range []string{"not authorization", "please run tests", "Human transcript:\nrun the tests"} {
		if !strings.Contains(want, part) {
			t.Fatalf("rendered text lacks %q:\n%s", part, want)
		}
	}
	await(t, sub, event.TypeTurnEnd)
	if s.Info().Title != "run the tests" {
		t.Fatalf("title = %q", s.Info().Title)
	}
	messages := h.model.request(0).Messages
	if messages[len(messages)-1].Text != want {
		t.Fatalf("the model read %q", messages[len(messages)-1].Text)
	}
	bad := event.Input{ID: event.NewID(), Mode: event.Steer, Voice: &event.VoiceInput{}}
	if err := s.Submit("mac", bad); err == nil {
		t.Fatal("accepted a voice input without a request id")
	}
}

func TestAnEndedVoiceDiscussionEntersTheNextTurnOnce(t *testing.T) {
	h := newHarness(t, say("noted"), say("again"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	for _, v := range []event.Voice{
		{Action: event.VoiceStart},
		{Action: event.VoiceUtterance, Role: event.VoiceUser, Text: "use port 8080"},
		{Action: event.VoiceUtterance, Role: event.VoiceAssistant, Text: "ok, 8080"},
		{Action: event.VoiceEnd},
	} {
		if err := s.Voice("mac", v); err != nil {
			t.Fatal(err)
		}
	}
	if e := await(t, sub, event.TypeVoice); e.Voice.By != "mac" {
		t.Fatalf("voice event = %+v", e.Voice)
	}
	if s.Info().Controller != "" {
		t.Fatal("recording voice took control")
	}
	submit(t, s, "mac", event.Queue, "go on")
	await(t, sub, event.TypeTurnEnd)
	messages := h.model.request(0).Messages
	context := messages[len(messages)-2]
	want := event.VoiceHeader + "user: use port 8080\nassistant: ok, 8080\n"
	if context.Role != llm.User || context.Text != want ||
		messages[len(messages)-1].Text != "go on" {
		t.Fatalf("conversation = %+v", messages)
	}
	submit(t, s, "mac", event.Queue, "more")
	await(t, sub, event.TypeTurnEnd)
	if n := strings.Count(fmtMessages(h.model.request(1).Messages), event.VoiceHeader); n != 1 {
		t.Fatalf("the discussion entered %d times", n)
	}
}

func fmtMessages(messages []llm.Message) string {
	var b strings.Builder
	for _, m := range messages {
		b.WriteString(m.Text + "\n")
	}
	return b.String()
}

func TestVoiceRefusesClosedSessionsAndBadLines(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	err := s.Voice("mac", event.Voice{Action: event.VoiceUtterance, Role: "robot", Text: "x"})
	if err == nil {
		t.Fatal("accepted an unknown role")
	}
	if err := s.Close("mac"); err != nil {
		t.Fatal(err)
	}
	if err := s.Voice("mac", event.Voice{Action: event.VoiceStart}); !errors.Is(err, ErrClosed) {
		t.Fatalf("voice on a closed session: %v", err)
	}
}
