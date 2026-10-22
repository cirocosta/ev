package agent

import (
	"encoding/json"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func TestNonterminalAssistantPhaseContinuesTurn(t *testing.T) {
	for _, phase := range []string{"commentary", "partial_answer", "final_answer", ""} {
		t.Run(phase, func(t *testing.T) {
			var message llm.Message
			if err := json.Unmarshal(
				[]byte(`{"role":"assistant","text":"Checking.","phase":"`+phase+`"}`),
				&message,
			); err != nil {
				t.Fatal(err)
			}
			p := &scripted{answers: []func(llm.Request) (llm.Response, error){
				func(llm.Request) (llm.Response, error) { return llm.Response{Message: message}, nil },
				text("Done."),
			}}
			h := &host{}
			if _, err := loop(p).Run(t.Context(), h); err != nil {
				t.Fatal(err)
			}
			want := 1
			if phase == "commentary" || phase == "partial_answer" {
				want = 2
			}
			if len(p.requests) != want {
				t.Fatalf("requests = %d, want %d", len(p.requests), want)
			}
		})
	}
}

// a model that keeps answering with commentary must not loop forever on the
// reader's tokens: a few continuations, then the turn ends.
func TestCommentaryContinuationsAreBounded(t *testing.T) {
	commentary := func(llm.Request) (llm.Response, error) {
		return llm.Response{Message: llm.Message{
			Role: llm.Assistant, Text: "Still thinking.", Phase: "commentary",
		}}, nil
	}
	p := &scripted{}
	for range 10 {
		p.answers = append(p.answers, commentary)
	}
	if _, err := loop(p).Run(t.Context(), &host{}); err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != maxCommentary+1 {
		t.Fatalf("requests = %d, want %d", len(p.requests), maxCommentary+1)
	}
}
