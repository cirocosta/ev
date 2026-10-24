package agent

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func TestRouterReasoningCompactionUsesActiveProviderAndModel(t *testing.T) {
	for _, tc := range []struct {
		name, model, role string
		codex             bool
		wantCompacts      int
	}{
		{name: "same router model", model: "router-a", role: llm.Assistant, wantCompacts: 1},
		{name: "different router model", model: "router-b", role: llm.Assistant},
		{name: "Codex with same model ID", model: "router-a", role: llm.Assistant, codex: true},
		{name: "non-assistant replay", model: "router-a", role: llm.User},
	} {
		t.Run(tc.name, func(t *testing.T) {
			server := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
					w.Header().Set("Content-Type", "text/event-stream")
					_, _ = fmt.Fprint(
						w,
						"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"summary\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
					)
				}),
			)
			t.Cleanup(server.Close)
			provider, err := llm.NewChat(llm.ChatConfig{
				Name:  llm.RouterName,
				Model: tc.model, URL: server.URL,
				Key: func() (string, error) { return "test-key", nil },
			})
			if err != nil {
				t.Fatal(err)
			}
			l := loop(provider)
			if tc.codex {
				l.Provider, err = llm.NewCodex(llm.CodexConfig{
					Model: tc.model, Home: t.TempDir(), CodexHome: t.TempDir(),
				})
				if err != nil {
					t.Fatal(err)
				}
			}
			messages := []llm.Message{
				{Role: llm.User, Text: "old question"},
				{Role: tc.role, Text: "old answer", Replay: &llm.Replay{
					Provider: llm.RouterName,
					Model:    "router-a",
					Items: []json.RawMessage{
						json.RawMessage(
							`{"reasoning_content":"` + strings.Repeat("x", 6000) + `"}`,
						),
					},
				}},
				{Role: llm.User, Text: "current question"},
			}
			before, _ := json.Marshal(messages)
			replay, _ := l.Provider.(replaySizer)
			wantKeep := len(messages)
			if tc.wantCompacts > 0 {
				wantKeep = 2
			}
			if got := keepFrom(messages, 100, replay); got != wantKeep {
				t.Fatalf("retained suffix = %d, want %d", got, wantKeep)
			}
			h := &host{messages: messages}
			l.Window = 2000
			if err := l.compact(t.Context(), h, new(llm.Usage), false); err != nil {
				t.Fatal(err)
			}
			if len(h.compacts) != tc.wantCompacts {
				t.Fatalf("compactions = %d, want %d", len(h.compacts), tc.wantCompacts)
			}
			if tc.wantCompacts > 0 &&
				(h.summary != "summary" || h.compacts[0].BeforeTokens <= h.compacts[0].AfterTokens) {
				t.Fatalf("compaction = %+v, summary = %q", h.compacts, h.summary)
			}
			after, _ := json.Marshal(messages)
			if string(before) != string(after) {
				t.Fatal("compaction mutated persisted replay")
			}
		})
	}
}

func TestRouterContextRejectionCompactsThroughChat(t *testing.T) {
	requests := 0
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var body struct {
			Messages []struct {
				Content string `json:"content"`
			}
			Tools []json.RawMessage
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
		}
		requests++
		if requests == 1 {
			w.WriteHeader(http.StatusBadRequest)
			_, _ = fmt.Fprint(
				w,
				`{"error":{"code":"context_length_exceeded","message":"too long"}}`,
			)
			return
		}
		answer := "answer"
		if requests == 2 {
			answer = "summary"
			if len(body.Tools) != 0 || !strings.Contains(body.Messages[0].Content, "compact") {
				t.Errorf("not a summary request: %+v", body)
			}
		} else if body.Messages[0].Content != "summary" {
			t.Errorf("retry missing summary: %+v", body)
		}
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = fmt.Fprintf(
			w,
			"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"%s\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
			answer,
		)
	}))
	defer server.Close()
	provider, err := llm.NewChat(
		llm.ChatConfig{
			Name:  llm.RouterName,
			Model: "router-test",
			URL:   server.URL,
			Key:   func() (string, error) { return "test-key", nil },
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	h := &host{messages: []llm.Message{
		{Role: llm.User, Text: strings.Repeat("old ", 1000)},
		{Role: llm.Assistant, Text: strings.Repeat("answer ", 600)},
		{Role: llm.User, Text: "question"},
	}}
	l := loop(provider)
	// use the catalog estimate to keep provider rejection as the trigger.
	replay, _ := l.Provider.(replaySizer)
	l.Window = estimate(l.request(h), replay)*100/(75*compactPercent/100) + 4
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	if requests != 3 || h.summary != "summary" || h.messages[len(h.messages)-1].Text != "answer" {
		t.Fatalf("requests=%d host=%+v", requests, h)
	}
}
