package agent

import (
	"context"
	"errors"
	"reflect"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestPromptCaptureMatchesRequestAndFailureStopsProvider(t *testing.T) {
	for _, fail := range []bool{false, true} {
		t.Run(map[bool]string{false: "matches", true: "failure"}[fail], func(t *testing.T) {
			p := &scripted{answers: []func(llm.Request) (llm.Response, error){text("done")}}
			var captured event.Prompt
			sentinel := errors.New("journal failed")
			l := Loop{
				Provider:     p,
				Tools:        tool.New(t.TempDir(), nil, nil),
				Instructions: "exact instructions",
				CapturePrompt: func(prompt PromptCapture) error {
					captured = prompt.Prompt
					if fail {
						return sentinel
					}
					return nil
				},
			}
			_, err := l.Run(context.Background(), &host{})
			if fail {
				if !errors.Is(err, sentinel) || len(p.requests) != 0 {
					t.Fatalf("provider called after failed capture: %v", err)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			r := p.requests[0]
			if captured.Scope != "system" || captured.Instructions != r.Instructions ||
				!reflect.DeepEqual(captured.Tools, r.Tools) {
				t.Fatal("capture differs from request")
			}
		})
	}
}
