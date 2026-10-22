package session

import (
	"context"
	"os"
	"path/filepath"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestSteeringReconsidersUnstartedTools(t *testing.T) {
	for _, mode := range []string{event.Steer, event.Queue} {
		t.Run(mode, func(t *testing.T) {
			started, release := make(chan struct{}), make(chan struct{})
			h := newHarness(
				t,
				func(ctx context.Context, _ llm.Request, _ llm.Stream) (llm.Response, error) {
					close(started)
					select {
					case <-release:
					case <-ctx.Done():
						return llm.Response{}, ctx.Err()
					}
					return llm.Response{
						Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{
							{
								ID:        "write",
								Name:      "write_file",
								Arguments: []byte(`{"path":"result","content":"old task"}`),
							},
						}},
					}, nil
				},
				say("reconsidered"),
				say("queued answer"),
			)
			s := h.create(event.FullAccess)
			sub := subscribe(t, s)
			submit(t, s, "a", event.Steer, "write the file")
			<-started
			submit(t, s, "a", mode, "do not write the file")
			close(release)
			await(t, sub, event.TypeTurnEnd)
			if mode == event.Queue {
				await(t, sub, event.TypeTurnEnd)
			}
			_, err := os.Stat(filepath.Join(h.dir, "result"))
			if mode == event.Steer && !os.IsNotExist(err) {
				t.Fatalf("steering did not stop obsolete work: %v", err)
			}
			if mode == event.Queue && err != nil {
				t.Fatalf("queued input changed the running turn: %v", err)
			}
			state := s.snapshot()
			if len(state.OpenCalls()) != 0 {
				t.Fatal("left unanswered tool calls")
			}
			for _, m := range state.Messages {
				if m.ToolCallID == "write" && mode == event.Steer &&
					(!m.Skipped || m.Failed || m.Run != nil) {
					t.Fatalf("skipped call claimed execution: %+v", m)
				}
			}
		})
	}
}
