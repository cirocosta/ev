package session

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

type routerRequest struct {
	Model    string `json:"model"`
	Messages []struct {
		Role             string `json:"role"`
		Content          string `json:"content"`
		ToolCallID       string `json:"tool_call_id"`
		Reasoning        string `json:"reasoning"`
		ReasoningContent string `json:"reasoning_content"`
		ToolCalls        []struct {
			ID string `json:"id"`
		} `json:"tool_calls"`
	} `json:"messages"`
}

func routerHarness(t *testing.T, replies ...string) (*harness, <-chan routerRequest) {
	t.Helper()
	requests := make(chan routerRequest, 8)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var request routerRequest
		if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
			t.Errorf("decode chat request: %v", err)
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		if r.Method != http.MethodPost || r.Header.Get("Authorization") != "Bearer test-key" {
			t.Errorf("unexpected request: %s %v", r.Method, r.Header)
		}
		requests <- request
		if len(replies) == 0 {
			t.Error("unexpected extra model request")
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		reply := replies[0]
		replies = replies[1:]
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = fmt.Fprint(w, reply)
	}))
	t.Cleanup(server.Close)
	provider, err := llm.NewChat(llm.ChatConfig{
		Name:  llm.RouterName,
		Model: "router-test", URL: server.URL,
		Key: func() (string, error) { return "test-key", nil }, Version: "test",
	})
	if err != nil {
		t.Fatal(err)
	}
	h := newHarness(t)
	h.manager.deps.Runtime = native(provider, 0)
	return h, requests
}

func routerSSE(delta, finish string) string {
	return "data: {\"choices\":[{\"index\":0,\"delta\":" + delta + "}]}\n\n" +
		"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"" + finish + "\"}]}\n\n" +
		"data: [DONE]\n\n"
}

func routerNextRequest(t *testing.T, requests <-chan routerRequest) routerRequest {
	t.Helper()
	select {
	case request := <-requests:
		return request
	case <-time.After(10 * time.Second):
		t.Fatal("router received no request")
		return routerRequest{}
	}
}

func routerCreate(t *testing.T, h *harness, permissions string) *Session {
	t.Helper()
	s, err := h.manager.Create(event.NewID(), h.dir, os.Environ(), event.Settings{
		Provider: "ai-model-router", Model: "router-test", Permissions: permissions,
	}, nil)
	if err != nil {
		t.Fatal(err)
	}
	return s
}

func TestRouterSessionToolApproval(t *testing.T) {
	for _, approved := range []bool{true, false} {
		t.Run(fmt.Sprintf("approved=%v", approved), func(t *testing.T) {
			h, requests := routerHarness(
				t,
				routerSSE(
					`{"reasoning_content":"make the requested file","tool_calls":[{"index":0,"id":"router-call","type":"function","function":{"name":"shell","arguments":"{\"action\":\"run\",\"command\":\"printf router-output > marker; cat marker\"}"}}]}`,
					"tool_calls",
				),
				routerSSE(`{"content":"finished"}`, "stop"),
			)
			s := routerCreate(t, h, event.Ask)
			sub := subscribe(t, s)
			submit(t, s, "a", event.Queue, "create marker")
			approval := await(t, sub, event.TypeApproval).Approval
			if approval.CallID != "router-call" || approval.Tool != "shell" {
				t.Fatalf("approval = %+v", approval)
			}
			if err := s.Decide(
				"a",
				event.Decision{Approval: approval.ID, Approved: approved},
			); err != nil {
				t.Fatal(err)
			}
			if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
				t.Fatalf("end = %+v", end)
			}
			_, err := os.Stat(filepath.Join(h.dir, "marker"))
			if approved && err != nil {
				t.Fatalf("approved tool did not create marker: %v", err)
			}
			if !approved && !os.IsNotExist(err) {
				t.Fatalf("denied tool changed disk: %v", err)
			}
			got := messages(s)
			if len(got) != 4 || got[2].Role != llm.Tool || got[2].ToolCallID != "router-call" ||
				got[2].Failed == approved ||
				got[3].Text != "finished" {
				t.Fatalf("messages = %+v", got)
			}
			first := routerNextRequest(t, requests)
			if first.Model != "router-test" {
				t.Fatalf("model = %q", first.Model)
			}
			next := routerNextRequest(t, requests)
			history := next.Messages
			if len(history) < 3 {
				t.Fatalf("history = %+v", history)
			}
			assistant, result := history[len(history)-2], history[len(history)-1]
			if len(assistant.ToolCalls) != 1 || assistant.ToolCalls[0].ID != "router-call" ||
				assistant.ReasoningContent != "make the requested file" ||
				result.Role != llm.Tool ||
				result.ToolCallID != "router-call" ||
				result.Content != got[2].Text {
				t.Fatalf("tool replay = %+v", history)
			}
			if approved && !strings.Contains(result.Content, "router-output") {
				t.Fatalf("tool output = %q", result.Content)
			}
		})
	}
}

func TestRouterSessionReasoningSurvivesManagerRecovery(t *testing.T) {
	h, requests := routerHarness(
		t,
		routerSSE(
			`{"reasoning":"private reasoning","reasoning_content":"persisted thought","content":"first answer"}`,
			"stop",
		),
		routerSSE(`{"content":"second answer"}`, "stop"),
	)
	s := routerCreate(t, h, event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "first question")
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
		t.Fatalf("end = %+v", end)
	}
	routerNextRequest(t, requests)
	id := s.Info().ID
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	deps := *h.manager.deps
	manager, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	recovered, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	got := messages(recovered)
	if len(got) != 2 || got[1].Replay == nil || got[1].Replay.Provider != "ai-model-router" ||
		got[1].Replay.Model != "router-test" {
		t.Fatalf("recovered messages = %+v", got)
	}
	sub = subscribe(t, recovered)
	sub.Replay = nil
	submit(t, recovered, "a", event.Queue, "follow-up")
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
		t.Fatalf("end = %+v", end)
	}
	request := routerNextRequest(t, requests)
	var found bool
	for _, message := range request.Messages {
		if message.Role == llm.Assistant && message.Content == "first answer" {
			found = true
			if message.Reasoning != "private reasoning" ||
				message.ReasoningContent != "persisted thought" {
				t.Fatalf("recovered reasoning = %+v", message)
			}
		}
	}
	if !found {
		t.Fatalf("recovered answer missing from request: %+v", request)
	}
}
