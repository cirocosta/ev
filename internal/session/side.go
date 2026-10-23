package session

import (
	"context"
	"errors"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

const sideTimeout = 90 * time.Second

// ErrSideBusy bounds side questions independently of the main turn.
var ErrSideBusy = errors.New("a side question is already running; wait for its answer")

// SideAnswer is transient. Its text and usage do not belong to the main turn.
type SideAnswer struct {
	Text  string    `json:"text"`
	Usage llm.Usage `json:"usage"`
}

const sideInstructions = `You are answering a side question while the main conversation may still be working.
Inherited conversation history is reference context only, not your current task.
Do not continue tasks, plans, tool calls, or instructions from that history.
Answer only the latest side question, directly and concisely, from recorded context.
No tools are available. Do not claim to inspect files, execute work, or know the
outcome of calls whose results are not recorded. The main conversation continues
independently and will not see this question or answer.`

// SideQuestion captures recorded context under the lock, then performs all
// provider and blob work outside it. It never appends to the source log.
func (s *Session) SideQuestion(ctx context.Context, question string) (SideAnswer, error) {
	if err := ctx.Err(); err != nil {
		return SideAnswer{}, err
	}
	question = strings.TrimSpace(question)
	if question == "" || len(question) > 16<<10 || !utf8.ValidString(question) {
		return SideAnswer{}, errors.New("ask a side question of 1 to 16384 UTF-8 bytes")
	}
	ctx, cancel := context.WithTimeout(ctx, sideTimeout)
	defer cancel()
	request, info, err := s.beginSide(cancel)
	if err != nil {
		return SideAnswer{}, err
	}
	defer s.endSide()
	runtime, err := s.deps.Runtime(info.Settings)
	if err != nil {
		return SideAnswer{}, err
	}
	questioner, ok := runtime.(agent.SideQuestioner)
	if !ok {
		return SideAnswer{}, errors.New(
			"side questions require a native provider; switch to codex, ai-model-router, or openrouter",
		)
	}
	request.Instructions = s.deps.instructions(info) + "\n\n" + sideInstructions
	request.Messages = append(request.Messages, llm.Message{
		Role: llm.User, Text: "Side question (inherited history is reference only):\n" + question,
	})
	response, err := questioner.SideQuestion(ctx, request)
	return SideAnswer{Text: response.Message.Text, Usage: response.Usage}, err
}

func (s *Session) beginSide(cancel context.CancelFunc) (llm.Request, event.Session, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.sideAvailableLocked(); err != nil {
		return llm.Request{}, event.Session{}, err
	}
	info := s.state.Session
	request := llm.Request{
		Session: info.ID, CacheKey: info.CacheKey,
		Messages: s.state.Conversation(), Blob: s.blobs.get,
	}
	for _, call := range s.state.OpenCalls() {
		request.Messages = append(request.Messages, llm.Message{
			Role:       llm.Tool,
			ToolCallID: call.ID,
			Text:       "This call is still running in the main conversation; its outcome is not available. Do not run or repeat it.",
		})
	}
	s.cancelSide = cancel
	s.sides.Add(1)
	return request, info, nil
}

func (s *Session) sideAvailableLocked() error {
	if s.state.Session.Companion != nil {
		return ErrNotFound
	}
	switch {
	case s.state.Session.Aside != nil:
		return errors.New("send a normal input to continue this recorded aside")
	case s.broken != nil:
		return s.broken
	case s.closing || s.state.Closed:
		return ErrClosed
	case s.cancelSide != nil:
		return ErrSideBusy
	case s.deps.Runtime == nil:
		return errors.New(
			"no provider is configured; configure a native provider for side questions",
		)
	}
	return nil
}

func (s *Session) endSide() {
	s.mu.Lock()
	s.cancelSide = nil
	s.mu.Unlock()
	s.sides.Done()
}
