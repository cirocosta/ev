package event

import "testing"

func TestVoiceInputResumesDelegationAndUsesHumanTitle(t *testing.T) {
	for _, mode := range []string{Steer, Queue} {
		t.Run(mode, func(t *testing.T) {
			var s State
			push := func(e Event) { t.Helper(); e.Seq = s.LastSeq + 1; apply(t, &s, e) }
			push(Event{Type: TypeSession, Session: &Session{ID: "parent"}})
			child := ChildID("parent", "call")
			push(
				Event{
					Type: TypeDelegation,
					Delegation: &Delegation{
						Action:      "start",
						Child:       child,
						Call:        "call",
						Task:        "work",
						Permissions: Ask,
						Status:      "starting",
					},
				},
			)
			push(Event{Type: TypeDelegation, Delegation: &Delegation{Action: "pause"}})
			if !s.Delegation(child).Paused {
				t.Fatal("child was not paused")
			}
			voice := &VoiceInput{Request: "voice-request", Human: "run the tests", Revision: 1}
			push(
				Event{
					Type: TypeInput,
					Input: &Input{
						ID:    "resume",
						Mode:  mode,
						Text:  voice.Text("generated instructions"),
						Voice: voice,
					},
				},
			)
			if s.Title != "run the tests" {
				t.Fatalf("title = %q", s.Title)
			}
			if s.Delegation(child).Paused || !s.DelegationWorking() {
				t.Fatal("voice input did not resume delegation")
			}
		})
	}
}
