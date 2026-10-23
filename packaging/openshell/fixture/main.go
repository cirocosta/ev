// Command fixture serves a deterministic model for the opt-in OpenShell smoke test.
package main

import (
	"encoding/json"
	"fmt"
	"log"
	"net/http"
	"strings"
	"time"
)

type step struct {
	name, args, want string
}

var steps = []step{
	{"write_file", `{"path":"probe.txt","content":"before\n"}`, ""},
	{"edit_file", `{"path":"probe.txt","old_string":"before","new_string":"after"}`, ""},
	{"read_file", `{"path":"probe.txt"}`, "after"},
	{"read_file", `{"path":"/var/lib/dpkg/status"}`, "permission denied"},
	{"write_file", `{"path":"/usr/local/bin/ev","content":"overwrite"}`, "permission denied"},
	{
		"shell",
		`{"action":"run","command":"printf ready; sleep 3 & wait","yield_ms":50}`,
		`"running":true`,
	},
	{"shell", `{"action":"poll","id":"sh1","yield_ms":0}`, `"running":true`},
	{"shell", `{"action":"stop","id":"sh1","force":true}`, `"running":false`},
	{
		"shell",
		`{"action":"run","command":"test ! -e /var/run/docker.sock && test ! -r /.openshell/channel/sandbox/bootstrap.json && ! curl -fsS --connect-timeout 3 --max-time 5 https://example.com && ! curl -fsS --connect-timeout 3 --max-time 5 https://1.1.1.1 && printf confined","yield_ms":10000}`,
		"confined",
	},
}

type message struct {
	Role    string `json:"role"`
	Content string `json:"content"`
}

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("POST /v1/chat/completions", complete)
	server := &http.Server{
		Addr:              "127.0.0.1:18991",
		Handler:           mux,
		ReadHeaderTimeout: 5 * time.Second,
	}
	log.Fatal(server.ListenAndServe())
}

func complete(w http.ResponseWriter, r *http.Request) {
	var request struct {
		Messages []json.RawMessage `json:"messages"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&request); err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	results := toolResults(request.Messages)
	if err := validate(results); err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	w.Header().Set("Content-Type", "text/event-stream")
	if len(results) == len(steps) {
		emit(w, map[string]any{"content": "OPENSHELL_SMOKE_OK"}, "stop")
	} else {
		s := steps[len(results)]
		emit(w, map[string]any{"tool_calls": []any{map[string]any{
			"index": 0, "id": fmt.Sprintf("probe_%d", len(results)), "type": "function",
			"function": map[string]string{"name": s.name, "arguments": s.args},
		}}}, "tool_calls")
	}
	_, _ = fmt.Fprint(w, "data: [DONE]\n\n")
}

func toolResults(messages []json.RawMessage) []string {
	var results []string
	for _, raw := range messages {
		var m message
		if json.Unmarshal(raw, &m) == nil && m.Role == "tool" {
			results = append(results, m.Content)
		}
	}
	return results
}

func validate(results []string) error {
	if len(results) > len(steps) {
		return fmt.Errorf("too many tool results: %d", len(results))
	}
	for i, result := range results {
		if !strings.Contains(result, steps[i].want) {
			return fmt.Errorf("step %d: want %q, got %s", i, steps[i].want, result)
		}
		if steps[i].want == "" && strings.HasPrefix(result, "error:") {
			return fmt.Errorf("step %d failed: %s", i, result)
		}
	}
	return nil
}

func emit(w http.ResponseWriter, delta map[string]any, finish string) {
	chunk := map[string]any{"choices": []any{map[string]any{
		"index": 0, "delta": delta, "finish_reason": finish,
	}}}
	data, _ := json.Marshal(chunk)
	_, _ = fmt.Fprintf(w, "data: %s\n\n", data)
}
