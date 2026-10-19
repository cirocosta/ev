package event

import (
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func TestDelegationReplayAndAtomicDelivery(t *testing.T) {
	var s State
	apply := func(e Event) {
		t.Helper()
		e.Seq = s.LastSeq + 1
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	parent := NewID()
	child := ChildID(parent, "call")
	apply(Event{Type: TypeSession, Session: &Session{ID: parent}})
	apply(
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
	apply(
		Event{
			Type: TypeDelegation,
			Delegation: &Delegation{
				Action:  "update",
				Child:   child,
				Status:  "unreachable",
				Machine: "resolved-host",
			},
		},
	)
	if got := s.Delegation(child).Machine; got != "resolved-host" {
		t.Fatalf("resolved machine = %q", got)
	}
	if s.DelegationActive() != 1 || s.DelegationPending() {
		t.Fatal("unreachable must remain active")
	}
	apply(Event{Type: TypeDelegation, Delegation: &Delegation{Action: "pause"}})
	apply(
		Event{
			Type:       TypeDelegation,
			Delegation: &Delegation{Action: "update", Child: child, Status: Done, Text: "answer"},
		},
	)
	if s.DelegationPending() || !s.Delegation(child).Paused {
		t.Fatal("paused result became autonomous")
	}
	apply(Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}})
	message := Message{
		Message:    llm.Message{Role: llm.User, Text: "unattributed"},
		Delegation: child,
	}
	e := Event{Seq: s.LastSeq + 1, Type: TypeMessage, Message: &message}
	if s.Apply(e) == nil || s.Delegation(child).Delivered || len(s.Messages) != 0 {
		t.Fatal("invalid delivery mutated fold")
	}
	message.Text = DelegationText(*s.Delegation(child))
	apply(Event{Type: TypeMessage, Message: &message})
	if !s.Delegation(child).Delivered {
		t.Fatal("result not delivered")
	}
	if s.Apply(Event{Seq: s.LastSeq + 1, Type: TypeMessage, Message: &message}) == nil {
		t.Fatal("duplicate delivery accepted")
	}
	if s.Apply(
		Event{
			Seq:  s.LastSeq + 1,
			Type: TypeDelegation,
			Delegation: &Delegation{
				Action: "update",
				Child:  child,
				Status: Done,
				Text:   "later task",
			},
		},
	) == nil {
		t.Fatal("terminal task replaced")
	}
}

func TestChildApprovalSurvivesParentTurn(t *testing.T) {
	s := State{}
	events := []Event{
		{Type: TypeSession, Session: &Session{ID: NewID()}},
		{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{Type: TypeApproval, Approval: &Approval{ID: "approval", Delegation: "child"}},
		{Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "turn", Status: Done}},
		{Type: TypeDecision, Decision: &Decision{Approval: "approval", Approved: true}},
	}
	for i, e := range events {
		e.Seq = uint64(i + 1)
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
		if i == 3 && s.Approval == nil {
			t.Fatal("parent end withdrew child approval")
		}
	}
}

func TestAcceptedInputResumesPausedDelegations(t *testing.T) {
	for _, mode := range []string{Steer, Queue} {
		t.Run(mode, func(t *testing.T) {
			var s State
			apply := func(e Event) {
				t.Helper()
				e.Seq = s.LastSeq + 1
				if err := s.Apply(e); err != nil {
					t.Fatal(err)
				}
			}
			parent := NewID()
			child := ChildID(parent, "call")
			apply(Event{Type: TypeSession, Session: &Session{ID: parent}})
			input := Input{ID: "original", Mode: mode, Text: "work"}
			apply(Event{Type: TypeInput, Input: &input})
			apply(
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
			apply(Event{Type: TypeDelegation, Delegation: &Delegation{Action: "pause"}})
			seq := s.LastSeq
			if s.Apply(Event{Seq: seq + 1, Type: TypeInput, Input: &input}) == nil {
				t.Fatal("duplicate input accepted")
			}
			if !s.Delegation(child).Paused || s.LastSeq != seq || s.DelegationWorking() {
				t.Fatal("duplicate input resumed paused delegation")
			}
			input.ID = "resume"
			apply(Event{Type: TypeInput, Input: &input})
			if s.Delegation(child).Paused || s.Delegation(child).Terminal() ||
				!s.DelegationWorking() ||
				s.DelegationPending() {
				t.Fatal("accepted input did not resume unfinished delegation")
			}
			apply(
				Event{
					Type: TypeDelegation,
					Delegation: &Delegation{
						Action: "update",
						Child:  child,
						Status: Done,
						Text:   "answer",
					},
				},
			)
			if !s.DelegationPending() {
				t.Fatal("resumed result not pending")
			}
			apply(Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}})
			apply(
				Event{
					Type: TypeMessage,
					Message: &Message{
						Message: llm.Message{
							Role: llm.User,
							Text: DelegationText(*s.Delegation(child)),
						},
						Delegation: child,
					},
				},
			)
			if !s.Delegation(child).Delivered || s.DelegationPending() {
				t.Fatal("resumed result not delivered")
			}
		})
	}
}
