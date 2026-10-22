package session

import (
	"context"
	"errors"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestSideQuestionLeavesRunningTurnIndependent(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	h := newHarness(
		t,
		call(tool.AskTool, askArgs),
		func(ctx context.Context, r llm.Request, stream llm.Stream) (llm.Response, error) {
			if len(r.Tools) != 0 || !strings.Contains(r.Instructions, "reference context only") {
				t.Errorf("side question lacks its boundary: %+v", r)
			}
			if !strings.Contains(lastTool(r.Messages), "still running") {
				t.Errorf("unfinished call was not answered: %+v", r.Messages)
			}
			stream.Text("private side text")
			close(started)
			select {
			case <-release:
			case <-ctx.Done():
				return llm.Response{}, ctx.Err()
			}
			return llm.Response{
				Message: llm.Message{Role: llm.Assistant, Text: "side answer"},
				Usage:   llm.Usage{InputTokens: 91, OutputTokens: 12},
			}, nil
		},
		say("main done"),
	)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Steer, "main task")
	question := await(t, sub, event.TypeQuestion).Question
	before := s.snapshot()
	done := make(chan error, 1)
	go func() {
		answer, err := s.SideQuestion(t.Context(), "what is happening?")
		if err == nil && (answer.Text != "side answer" || answer.Usage.InputTokens != 91) {
			err = errors.New("wrong side answer or usage")
		}
		done <- err
	}()
	<-started
	if _, err := s.SideQuestion(t.Context(), "second question"); !errors.Is(err, ErrSideBusy) {
		t.Errorf("concurrent question: %v", err)
	}
	if current := s.snapshot(); !reflect.DeepEqual(before, current) {
		t.Error("side question changed the source")
	}
	if err := s.Answer(
		"a",
		event.Answer{Question: question.ID, Answers: []event.Reply{{Options: []int{0}}, {}}},
	); err != nil {
		t.Fatal(err)
	}
	if end := await(
		t,
		sub,
		event.TypeTurnEnd,
	).TurnEnd; end.Status != event.Done ||
		end.Usage.InputTokens != 0 {
		t.Fatalf("side work blocked or charged the main turn: %+v", end)
	}
	afterMain := s.snapshot()
	close(release)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(afterMain, s.snapshot()) {
		t.Fatal("side answer entered the source log")
	}
	for _, m := range h.model.request(2).Messages {
		if strings.Contains(m.Text, "private side") || strings.Contains(m.Text, "still running") {
			t.Fatalf("side state leaked into the main request: %+v", m)
		}
	}
}

func TestSideQuestionCancellationAndShutdownReleaseResources(t *testing.T) {
	for _, shutdown := range []bool{false, true} {
		t.Run(
			map[bool]string{false: "request canceled", true: "session shutdown"}[shutdown],
			func(t *testing.T) {
				started := make(chan struct{})
				h := newHarness(
					t,
					func(ctx context.Context, _ llm.Request, _ llm.Stream) (llm.Response, error) {
						close(started)
						<-ctx.Done()
						return llm.Response{}, ctx.Err()
					},
					say("next answer"),
				)
				s := h.create(event.FullAccess)
				ctx, cancel := context.WithCancel(t.Context())
				defer cancel()
				done := make(chan error, 1)
				go func() { _, err := s.SideQuestion(ctx, "question"); done <- err }()
				<-started
				if shutdown {
					if err := s.shutdown(); err != nil {
						t.Fatal(err)
					}
				} else {
					cancel()
				}
				if err := <-done; !errors.Is(err, context.Canceled) {
					t.Fatalf("error = %v", err)
				}
				answer, err := s.SideQuestion(t.Context(), "next")
				if shutdown && !errors.Is(err, ErrClosed) ||
					!shutdown && (err != nil || answer.Text != "next answer") {
					t.Fatalf("next answer = %+v, %v", answer, err)
				}
			},
		)
	}
}

type noSideRuntime struct{}

func (noSideRuntime) Run(context.Context, agent.Turn) (llm.Usage, error) { return llm.Usage{}, nil }

func TestSideQuestionValidatesBeforeCallingProvider(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	for _, question := range []string{"", "  ", strings.Repeat("x", 16385), string([]byte{0xff})} {
		if _, err := s.SideQuestion(t.Context(), question); err == nil {
			t.Fatalf("accepted invalid question of %d bytes", len(question))
		}
	}
	h.manager.deps.Runtime = func(event.Settings) (agent.Runtime, error) { return noSideRuntime{}, nil }
	before := s.snapshot()
	if _, err := s.SideQuestion(
		t.Context(),
		"question",
	); err == nil ||
		!strings.Contains(err.Error(), "native provider") {
		t.Fatalf("unsupported runtime: %v", err)
	}
	if !reflect.DeepEqual(before, s.snapshot()) {
		t.Fatal("unsupported side question changed the source")
	}
}

func TestSideQuestionUsesCompactedContextWithoutInstallingAnother(t *testing.T) {
	h := newHarness(t, say("side answer"))
	s := h.create(event.FullAccess)
	s.mu.Lock()
	for _, e := range []event.Event{
		{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{Role: llm.User, Text: "old"}}},
		{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "old answer"}}},
		{Type: event.TypeCompact, Compact: &event.Compact{Start: 2, Summary: "summary"}},
		{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{Role: llm.User, Text: "latest"}}},
	} {
		if err := s.appendLocked(e); err != nil {
			s.mu.Unlock()
			t.Fatal(err)
		}
	}
	s.mu.Unlock()
	before := s.snapshot()
	if _, err := s.SideQuestion(t.Context(), "question"); err != nil {
		t.Fatal(err)
	}
	messages := h.model.request(0).Messages
	if len(messages) != 3 || !strings.Contains(messages[0].Text, "summary") ||
		messages[1].Text != "latest" {
		t.Fatalf("side context = %+v", messages)
	}
	if !reflect.DeepEqual(before, s.snapshot()) {
		t.Fatal("side question changed compaction state")
	}
}
