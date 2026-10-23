package event

import (
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func TestMailWireFixtureMatchesCanonicalGoEnvelope(t *testing.T) {
	data, err := os.ReadFile("../../view/crates/ev-protocol/tests/fixtures/mail.json")
	if err != nil {
		t.Fatal(err)
	}
	var mail Mail
	if err := json.Unmarshal(data, &mail); err != nil {
		t.Fatal(err)
	}
	if err := mail.Check(); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(mail.Context, `\b\f`) ||
		!strings.Contains(mail.Context, `\u003c\u003e\u0026`) {
		t.Fatal("fixture must exercise Go control and HTML escaping")
	}
}

func testMail(to string) Mail {
	m := Mail{
		Key:  "update",
		From: SessionAddress{Machine: "a", Session: strings.Repeat("a", 32)},
		To: SessionAddress{
			Machine: "b",
			Session: to,
		},
		Turn: "turn",
		Call: "call",
		Text: "contract changed",
	}
	m.ID = m.ReceiptID()
	m.Context = m.ModelText()
	return m
}

func TestMailFoldDoesNotQueueHumanWorkOrClearPause(t *testing.T) {
	id := strings.Repeat("b", 32)
	mail := testMail(id)
	s := fold(
		t,
		Event{Type: TypeSession, Session: &Session{ID: id}},
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}},
		Event{
			Type:    TypeTurnEnd,
			TurnEnd: &TurnEnd{ID: "t", Status: Failed, Reason: ReasonCompaction},
		},
		Event{Type: TypeMail, Mail: &mail},
	)
	if len(s.Inbox) != 1 || len(s.Queue()) != 0 || s.Turn != "" || s.Paused != "t" ||
		s.Inbox[0].Delivered {
		t.Fatalf("mail changed execution state: %+v", s)
	}
}

func TestMailDeliveryValidatesEnvelopeAndDeliversOnce(t *testing.T) {
	id := strings.Repeat("b", 32)
	mail := testMail(id)
	s := fold(
		t,
		Event{Type: TypeSession, Session: &Session{ID: id}},
		Event{Type: TypeMail, Mail: &mail},
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}},
	)
	bad := Event{
		Seq:     s.LastSeq + 1,
		Type:    TypeMessage,
		Message: &Message{Mail: mail.ID, Message: llm.Message{Role: llm.User, Text: "forged"}},
	}
	if err := s.Apply(bad); err == nil || s.Inbox[0].Delivered {
		t.Fatal("accepted forged delivery")
	}
	bad.Message.Text = mail.Context
	if err := s.Apply(bad); err != nil {
		t.Fatal(err)
	}
	if !s.Inbox[0].Delivered || s.Messages[0].Mail != mail.ID {
		t.Fatal("missing provenance")
	}
	bad.Seq++
	if err := s.Apply(bad); err == nil {
		t.Fatal("accepted duplicate delivery")
	}
}

func TestMailRejectsDuplicateReceiptAndTamperedContext(t *testing.T) {
	id := strings.Repeat("b", 32)
	mail := testMail(id)
	s := fold(
		t,
		Event{Type: TypeSession, Session: &Session{ID: id}},
		Event{Type: TypeMail, Mail: &mail},
	)
	if err := s.Apply(Event{Seq: s.LastSeq + 1, Type: TypeMail, Mail: &mail}); err == nil {
		t.Fatal("duplicate accepted")
	}
	mail.Key = "new"
	mail.ID = mail.ReceiptID()
	if err := mail.Check(); err == nil {
		t.Fatal("accepted noncanonical context")
	}
}

func TestMailFingerprintSurvivesLaterAttemptButNotChangedEvidence(t *testing.T) {
	m := testMail(strings.Repeat("b", 32))
	original := m.Fingerprint()
	m.Turn, m.Call = "later", "retry"
	if m.Fingerprint() != original {
		t.Fatal("attempt changed canonical payload")
	}
	m.Text += "changed"
	if m.Fingerprint() == original {
		t.Fatal("content not fingerprinted")
	}
}

func TestForkRetainsDeliveredPeerContextNotPendingInbox(t *testing.T) {
	id := strings.Repeat("b", 32)
	m := testMail(id)
	events := []Event{
		{Type: TypeSession, Session: &Session{ID: id}},
		{Type: TypeMail, Mail: &m},
		{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}},
		{
			Type:    TypeMessage,
			Message: &Message{Mail: m.ID, Message: llm.Message{Role: llm.User, Text: m.Context}},
		},
	}
	for i := range events {
		events[i].Seq = uint64(i + 1)
	}
	copied, err := ForkEvents(events, NewID(), 4)
	if err != nil {
		t.Fatal(err)
	}
	var state State
	for _, e := range copied {
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if len(state.Inbox) != 0 || len(state.Messages) != 1 || state.Messages[0].Mail != m.ID {
		t.Fatal("fork adopted inbox or lost attribution")
	}
}
