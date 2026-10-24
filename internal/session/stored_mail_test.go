package session

import (
	"errors"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestStoredMailDuplicateRequiresSuccessfulDurabilityConfirmation(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	mail := durabilityMail(h, s)
	events := append([]event.Event(nil), s.events...)
	j := s.journal
	j.file = &faultFile{journalFile: j.file, sync: true}
	if _, err := h.manager.receiveStoredJournal(j, events, mail); err == nil {
		t.Fatal("first sync unexpectedly succeeded")
	}
	// A new stored open can read the complete but unsynced line. It has no
	// in-memory pending marker; accepting its duplicate must still confirm sync.
	events = append(
		events,
		event.Event{Seq: uint64(len(events) + 1), Type: event.TypeMail, Mail: &mail},
	)
	if receipt, err := h.manager.receiveStoredJournal(j, events, mail); err == nil {
		t.Fatalf("unsynced duplicate reported accepted: %+v", receipt)
	}
}

func TestStoredMailPreservesPreviousTurnOutcome(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	host := diagnosticTurn(t, s)
	s.mu.Lock()
	err := s.endTurnLocked(host.id, llm.Usage{}, errors.New("fixture failed"))
	if err == nil {
		err = s.journal.close()
	}
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	h.manager.mu.Lock()
	delete(h.manager.sessions, s.Info().ID)
	h.manager.mu.Unlock()
	before, err := h.manager.Describe(s.Info().ID)
	if err != nil || before.Ended == nil {
		t.Fatalf("missing fixture outcome: %+v, %v", before, err)
	}
	if _, err := h.manager.receiveMail(durabilityMail(h, s)); err != nil {
		t.Fatal(err)
	}
	after, err := h.manager.Describe(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	if after.Ended == nil || after.Ended.Error != before.Ended.Error ||
		after.Ended.Status != before.Ended.Status {
		t.Fatalf("mail erased previous outcome: before %+v, after %+v", before.Ended, after.Ended)
	}
	if !after.Updated.After(before.Updated) {
		t.Fatal("mail did not advance the summary timestamp")
	}
}
