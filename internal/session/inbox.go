package session

import (
	"errors"
	"io/fs"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func mailReceipt(state *event.State, mail event.Mail) (tool.SessionReceipt, error) {
	r := tool.SessionReceipt{Recipient: mail.To, ID: mail.ID, Status: "accepted"}
	if old := state.MailByID(mail.ID); old != nil {
		if old.Fingerprint() != mail.Fingerprint() {
			return r, errors.New(
				"mail key was already accepted with different content; inspect the original receipt",
			)
		}
		r.Duplicate = true
	}
	return r, nil
}

// receiveMail never loads a runtime, claims control or schedules work. Stored
// recipients use the same journal lock/fold/durability as live owners, but no
// recovery callbacks. Their next ordinary load will recover interrupted work.
func (m *Manager) receiveMail(mail event.Mail) (tool.SessionReceipt, error) {
	if err := mail.Check(); err != nil {
		return tool.SessionReceipt{}, err
	}
	if mail.To.Machine != m.deps.machine() {
		return tool.SessionReceipt{}, errors.New("recipient machine does not match this server")
	}
	m.mu.Lock()
	if m.closed || m.deleting[mail.To.Session] != nil || m.archiving[mail.To.Session] != nil ||
		m.pending[mail.To.Session] != nil || m.forking[mail.To.Session] != nil || m.forkSources[mail.To.Session] != nil {
		m.mu.Unlock()
		return tool.SessionReceipt{}, ErrBusy
	}
	if s := m.sessions[mail.To.Session]; s != nil {
		m.mu.Unlock()
		return s.receiveMail(mail)
	}
	defer m.mu.Unlock()
	return m.receiveStoredMail(mail)
}

// receiveStoredMail holds the manager reservation against loading/deletion.
func (m *Manager) receiveStoredMail(mail event.Mail) (tool.SessionReceipt, error) {
	j, events, err := openJournal(m.path(mail.To.Session))
	if errors.Is(err, fs.ErrNotExist) {
		err = ErrNotFound
	}
	if err != nil {
		return tool.SessionReceipt{}, err
	}
	receipt, writeErr := m.receiveStoredJournal(j, events, mail)
	return receipt, errors.Join(writeErr, j.close())
}

func (m *Manager) receiveStoredJournal(
	j *journal,
	events []event.Event,
	mail event.Mail,
) (tool.SessionReceipt, error) {
	var state event.State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			return tool.SessionReceipt{}, err
		}
	}
	r, err := mailReceipt(&state, mail)
	if err != nil {
		return r, err
	}
	if r.Duplicate {
		// A complete line may be a prior attempt whose sync failed before close.
		return r, j.file.Sync()
	}
	e := event.Event{Seq: state.LastSeq + 1, Time: time.Now(), Type: event.TypeMail, Mail: &mail}
	if err := state.Apply(e); err != nil {
		return r, err
	}
	err = appendStoredMail(j, e)
	if err == nil {
		m.deps.touch()
	}
	return r, err
}

func appendStoredMail(j *journal, e event.Event) error {
	data, err := encode(e)
	if err != nil {
		return err
	}
	if err := j.fits(len(data), maxLogBytes); err != nil {
		return err
	}
	return j.write(data, true)
}

func (s *Session) receiveMail(mail event.Mail) (tool.SessionReceipt, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	r, err := mailReceipt(&s.state, mail)
	if err != nil {
		return r, err
	}
	if r.Duplicate {
		for _, e := range s.committedEventsLocked() {
			if e.Mail != nil && e.Mail.ID == mail.ID {
				return r, nil
			}
		}
		return r, errors.New(
			"peer receipt has an uncertain journal write; wait for explicit session recovery",
		)
	}
	if s.closing || s.broken != nil {
		return r, ErrClosed
	}
	return r, s.appendLocked(event.Event{Type: event.TypeMail, Mail: &mail})
}

func (s *Session) deliverMailLocked() (bool, error) {
	// Each safe boundary admits one bounded batch; mail never makes an idle turn eligible.
	count, bytes := 0, 0
	for _, mail := range s.state.Inbox {
		if mail.Delivered {
			continue
		}
		if count == 20 || bytes+len(mail.Context) > 64<<10 {
			break
		}
		if err := s.appendLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
			Mail: mail.ID, Message: llm.Message{Role: llm.User, Text: mail.Context},
		}}); err != nil {
			return count > 0, err
		}
		count++
		bytes += len(mail.Context)
	}
	return count > 0, nil
}

// committedEventsLocked excludes the folded tail whose journal write is uncertain.
// Passive reads and mail retries must not repair it or attest it as persisted.
func (s *Session) committedEventsLocked() []event.Event {
	last := len(s.events)
	if s.journal.pending != nil {
		last = len(s.journal.ends)
	}
	return s.events[:last]
}
