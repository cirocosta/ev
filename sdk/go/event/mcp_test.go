package event

import (
	"encoding/json"
	"strings"
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestMCPIdentityReplayAndProviderExclusion(t *testing.T) {
	raw := `{"type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"mcp__opaque","arguments":{}}],"mcp_calls":{"c":{"server":"fixture","tool":"echo"}}}}`
	var e Event
	if err := json.Unmarshal([]byte(raw), &e); err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(e)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(data), `"mcp_calls":{"c":{"server":"fixture","tool":"echo"}}`) {
		t.Fatalf("identity lost: %s", data)
	}
	s := fold(t, start(), Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}}, e)
	if got := s.Messages[0].MCPCalls["c"]; got != (MCPCall{Server: "fixture", Tool: "echo"}) {
		t.Fatalf("replayed identity: %+v", got)
	}
	data, err = json.Marshal(s.Conversation())
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(data), "mcp_calls") || strings.Contains(string(data), "fixture") {
		t.Fatalf("provider metadata leak: %s", data)
	}
	for _, raw := range []string{`{"role":"assistant","text":"legacy"}`, `{"role":"assistant","mcp_calls":{}}`} {
		var m Message
		if err := json.Unmarshal([]byte(raw), &m); err != nil {
			t.Fatal(err)
		}
		if len(m.MCPCalls) != 0 {
			t.Fatal("legacy identity")
		}
	}
	data, err = json.Marshal(Message{Message: llm.Message{Role: llm.Assistant}})
	if err != nil || strings.Contains(string(data), "mcp_calls") {
		t.Fatalf("empty sidecar: %s %v", data, err)
	}
}
