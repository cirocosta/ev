package session

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func durabilityMail(h *harness, s *Session) event.Mail {
	mail := event.Mail{
		From: event.SessionAddress{Machine: "sender", Session: event.NewID()},
		To:   event.SessionAddress{Machine: h.manager.deps.machine(), Session: s.Info().ID},
		Turn: "t", Call: "c", Key: "durability", Text: "peer data",
	}
	mail.ID = mail.ReceiptID()
	mail.Context = mail.ModelText()
	return mail
}

func TestLoadedMailRequiresSyncBeforeAcceptance(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	mail := durabilityMail(h, s)
	s.journal.file = &faultFile{journalFile: s.journal.file, sync: true}
	if _, err := s.receiveMail(mail); err == nil {
		t.Fatal("reported accepted mail before a required sync succeeded")
	}
}

func TestMailRetryAndPassiveReadExcludeUncertainTail(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	mail := durabilityMail(h, s)
	committed := len(s.events)
	s.journal.file = &recoverableFile{journalFile: s.journal.file, fault: "partial"}
	if _, err := s.receiveMail(mail); err == nil {
		t.Fatal("fixture did not fail its write")
	}
	if receipt, err := s.receiveMail(mail); err == nil {
		t.Errorf("uncertain receipt reported accepted on retry: %+v", receipt)
	}
	events, _, err := h.manager.passiveEvents(t.Context(), s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	if len(events) != committed {
		t.Errorf(
			"passive read exposed uncertain tail: got %d, committed %d",
			len(events),
			committed,
		)
	}
	if s.journal.pending == nil {
		t.Fatal("mail retry silently recovered the journal")
	}
}
