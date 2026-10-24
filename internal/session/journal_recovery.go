package session

import (
	"errors"
	"fmt"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// journalRecovery survives repeated failures while closing interrupted work.
// the event already folded in memory must be persisted, not executed again.
type journalRecovery struct {
	cause error
	usage llm.Usage
}

func (s *Session) journalFailedLocked(err error) {
	s.broken = err
	if s.recovery == nil {
		s.recovery = &journalRecovery{cause: err}
	}
	for _, cancel := range []func(){s.cancel, s.cancelSide, s.cancelAudit} {
		if cancel != nil {
			cancel()
		}
	}
}

// recoverSubmitLocked retries storage only on an explicit send, after earlier
// producers have settled. Background callbacks must never resume a failed turn.
func (s *Session) recoverSubmitLocked(client string) error {
	if s.recovery == nil {
		return nil
	}
	if s.closing || s.state.Closed || s.state.AsideClosing {
		return ErrClosed
	}
	return s.recoverJournalLocked(client)
}

// recoverJournalLocked also serves close retries, which repair storage without
// reviving the session or accepting new work.
func (s *Session) recoverJournalLocked(client string) error {
	if s.recovery == nil {
		return nil
	}
	if s.controller != "" && s.controller != client {
		return ErrNotController
	}
	if s.cancel != nil || s.cancelSide != nil || s.auditing || s.saving {
		return fmt.Errorf(
			"the session is stopping after a storage failure; retry sending once it settles: %w",
			s.recovery.cause,
		)
	}
	r := s.recovery
	if err := s.retryJournalLocked(); err != nil {
		return errors.Join(r.cause, err)
	}
	s.broken = nil
	return s.finishJournalRecoveryLocked(r)
}

func (s *Session) finishJournalRecoveryLocked(r *journalRecovery) error {
	if s.state.Turn != "" {
		if err := s.endTurnLocked(s.state.Turn, r.usage, r.cause); err != nil {
			// even a non-I/O closure failure must not silently resume the turn.
			s.broken = r.cause
			return errors.Join(r.cause, err)
		}
	}
	s.recovery = nil
	return nil
}

func (s *Session) retryJournalLocked() error {
	if s.journal.pending == nil {
		return nil
	}
	e := s.events[len(s.events)-1]
	if err := s.journal.retry(); err != nil {
		return err
	}
	if e.Type == event.TypeMessage && e.Message.Role == llm.Assistant {
		// the recovered record replaces its stream, just as a successful Record does.
		s.resetTextLocked()
	}
	s.publishLocked(e)
	return nil
}
