package event

import (
	"strings"
	"testing"
	"time"
)

func voiceEvent(seq uint64, v Voice) Event {
	return Event{Seq: seq, Time: time.Now(), Type: TypeVoice, Voice: &v}
}

func TestVoiceFoldKeepsABoundedDiscussionUntilItEnds(t *testing.T) {
	var s State
	apply(t, &s, Event{Seq: 1, Type: TypeSession, Session: &Session{ID: "s"}})
	apply(t, &s, voiceEvent(2, Voice{Action: VoiceStart, By: "mac"}))
	if live := s.VoiceLive(); live == nil || live.By != "mac" {
		t.Fatalf("live = %+v", live)
	}
	long := strings.Repeat("a", 3000)
	for i := range 5 {
		apply(
			t,
			&s,
			voiceEvent(uint64(3+i), Voice{Action: VoiceUtterance, Role: VoiceUser, Text: long}),
		)
	}
	if s.VoiceContext() != "" {
		t.Fatal("context before the end")
	}
	apply(t, &s, voiceEvent(8, Voice{Action: VoiceEnd}))
	context := s.VoiceContext()
	if s.VoiceLive() != nil || !strings.HasPrefix(context, VoiceHeader) ||
		len(context)-len(VoiceHeader) > maxVoiceContext || !strings.HasSuffix(context, long+"\n") {
		t.Fatalf("context of %d bytes", len(context))
	}
	// a start without an end, as after a crash, still keeps what was said.
	apply(t, &s, voiceEvent(9, Voice{Action: VoiceStart}))
	apply(t, &s, voiceEvent(10, Voice{Action: VoiceUtterance, Role: VoiceAssistant, Text: "bye"}))
	apply(t, &s, voiceEvent(11, Voice{Action: VoiceStart}))
	if !strings.HasSuffix(s.VoiceContext(), "assistant: bye\n") {
		t.Fatal("a restarted attachment lost the last one")
	}
}

func TestVoiceFoldRejectsBadEvents(t *testing.T) {
	var s State
	apply(t, &s, Event{Seq: 1, Type: TypeSession, Session: &Session{ID: "s"}})
	for _, v := range []Voice{
		{Action: "shout"},
		{Action: VoiceUtterance, Role: VoiceUser},
		{Action: VoiceUtterance, Role: "robot", Text: "x"},
		{Action: VoiceUtterance, Role: VoiceUser, Text: strings.Repeat("x", maxUtterance+1)},
	} {
		if err := s.Apply(voiceEvent(2, v)); err == nil {
			t.Fatalf("accepted %+v", v)
		}
	}
}

func apply(t *testing.T, s *State, e Event) {
	t.Helper()
	if err := s.Apply(e); err != nil {
		t.Fatal(err)
	}
}
