package term

import (
	"bytes"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestViewShowsVoiceAsWhatWasSaid(t *testing.T) {
	var out bytes.Buffer
	v := NewView(&out, ViewOptions{})
	voiceInput := &event.VoiceInput{Request: "d1", Human: "run the tests"}
	for _, e := range []event.Event{
		{Type: event.TypeVoice, Voice: &event.Voice{Action: event.VoiceStart}},
		{Type: event.TypeInput, Input: &event.Input{ID: "i1", Text: "Live voice ...", Voice: voiceInput}},
		{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "Live voice ..."}, Input: "i1",
		}},
		{Type: event.TypeVoice, Voice: &event.Voice{
			Action: event.VoiceUtterance, Role: event.VoiceUser, Text: "run the tests",
		}},
		{Type: event.TypeVoice, Voice: &event.Voice{Action: event.VoiceEnd}},
		{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: event.VoiceHeader + "user: hi\n"}, Voice: true,
		}},
	} {
		if err := v.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	got := out.String()
	for _, want := range []string{
		"voice started", "> (voice) run the tests", "you said: run the tests", "voice ended",
		"voice discussion added to the context",
	} {
		if !strings.Contains(got, want) {
			t.Errorf("missing %q in:\n%s", want, got)
		}
	}
	if strings.Contains(got, "Live voice") || strings.Contains(got, "user: hi") {
		t.Errorf("printed model-facing text:\n%s", got)
	}
}
