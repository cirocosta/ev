package llm

import (
	"encoding/json"
	"net/http"
	"testing"
)

func TestCodexForkCacheKeyAppliesToGenerationAndCompaction(t *testing.T) {
	checkpoint := `{"type":"compaction","encrypted_content":"checkpoint"}`
	c := newCodex(
		t,
		ownedHome(t, "tok"),
		"",
		fakeOpenAI{responses: func(w http.ResponseWriter, r *http.Request) {
			var body responseRequest
			if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
				t.Fatal(err)
			}
			if body.PromptCacheKey != "source" || r.Header.Get("session-id") != "fork" {
				t.Errorf(
					"cache key = %q, session = %q",
					body.PromptCacheKey,
					r.Header.Get("session-id"),
				)
			}
			writeSSE(w, sse(`{"type":"response.completed","response":{"output":[`+checkpoint+`]}}`))
		}},
	)
	request := Request{Session: "fork", CacheKey: "source"}
	if _, err := c.Complete(t.Context(), request, nil); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Compact(t.Context(), request); err != nil {
		t.Fatal(err)
	}
}
