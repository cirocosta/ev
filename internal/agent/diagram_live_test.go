package agent

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/visual"
)

// the opt-in check exercises the real Go↔Rust protocol without credentials.
func TestDiagramRepairWithInstalledHelper(t *testing.T) {
	helper := os.Getenv("EV_VISUAL_TEST_HELPER")
	if helper == "" {
		t.Skip("set EV_VISUAL_TEST_HELPER to the scratch-installed ev-validate binary")
	}
	for _, tc := range []struct{ language, invalid, valid string }{
		{"mermaid", "not-a-diagram\nA --> B", "flowchart LR\nA --> B"},
		{"svg", "<svg><script/></svg>", `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><rect width="100" height="50" fill="red"/></svg>`},
	} {
		t.Run(tc.language, func(t *testing.T) {
			var requests atomic.Int32
			server := httptest.NewServer(
				diagramFixture(t, &requests, tc.language, tc.invalid, tc.valid),
			)
			defer server.Close()
			p, err := llm.NewChat(llm.ChatConfig{
				Name: "fixture", Model: "fixture", URL: server.URL,
				Key: func() (string, error) { return "fixture-key", nil },
			})
			if err != nil {
				t.Fatal(err)
			}
			l := loop(p)
			l.Validator = visual.Client{Executable: helper}
			h := &diagramHost{}
			if _, err := l.Run(t.Context(), h); err != nil {
				t.Fatal(err)
			}
			if requests.Load() != 2 || len(h.repairs) != 2 || h.repairs[1].Status != "corrected" {
				t.Fatalf("requests=%d feedback=%+v", requests.Load(), h.repairs)
			}
		})
	}
}

func diagramFixture(
	t *testing.T,
	requests *atomic.Int32,
	language, invalid, valid string,
) http.HandlerFunc {
	t.Helper()
	return func(w http.ResponseWriter, r *http.Request) {
		var request struct {
			Tools []json.RawMessage `json:"tools"`
		}
		if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
			t.Error(err)
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		source := invalid
		if requests.Add(1) > 1 {
			source = valid
			if len(request.Tools) != 0 {
				t.Error("repair advertised tools")
			}
		}
		content, _ := json.Marshal("```" + language + "\n" + source + "\n```")
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = fmt.Fprintf(
			w,
			"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":%s}}]}\n\n",
			content,
		)
		_, _ = fmt.Fprint(
			w,
			"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
		)
	}
}

func TestDiagramRepairDoesNotRetryHTTPFailures(t *testing.T) {
	var requests atomic.Int32
	first := diagramFixture(t, &requests, "mermaid", "not-a-diagram", "unused")
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if requests.Load() == 0 {
			first(w, r)
			return
		}
		requests.Add(1)
		w.Header().Set("Retry-After", "0")
		w.WriteHeader(http.StatusServiceUnavailable)
	}))
	defer server.Close()
	p, err := llm.NewChat(llm.ChatConfig{
		Name: "fixture", Model: "fixture", URL: server.URL,
		Key: func() (string, error) { return "fixture-key", nil },
	})
	if err != nil {
		t.Fatal(err)
	}
	l := loop(p)
	l.Validator = invalidVisual{}
	if _, err := l.Run(t.Context(), &diagramHost{}); err == nil {
		t.Fatal("expected repair provider failure")
	}
	if requests.Load() != 2 {
		t.Fatalf("HTTP requests=%d; nested retries exceeded repair budget", requests.Load())
	}
}
