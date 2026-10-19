package session

import (
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// Voice records a voice event for client, which started the attachment.
// It changes no turn, so client need not control the session.
func (s *Session) Voice(client string, v event.Voice) error {
	v.By = client
	if err := v.Check(); err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	switch {
	case s.broken != nil:
		return s.broken
	case s.closing || s.state.Closed:
		return ErrClosed
	}
	return s.appendLocked(event.Event{Type: event.TypeVoice, Voice: &v})
}

// voiceContextLocked brings what was said in an ended voice conversation
// into the conversation, once, inside a turn.
func (s *Session) voiceContextLocked() error {
	text := s.state.VoiceContext()
	if text == "" || s.state.Turn == "" {
		return nil
	}
	return s.appendLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.User, Text: text},
		Voice:   true,
	}})
}
