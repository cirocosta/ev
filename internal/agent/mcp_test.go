package agent

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/mcp"
)

func TestMCPIdentityRecordedBeforeApproval(t *testing.T) {
	server := sdk.NewServer(&sdk.Implementation{Name: "fixture", Version: "1"}, nil)
	server.AddTool(
		&sdk.Tool{Name: "echo", InputSchema: json.RawMessage(`{"type":"object"}`)},
		func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
			return &sdk.CallToolResult{}, nil
		},
	)
	httpServer := httptest.NewServer(
		sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server { return server }, nil),
	)
	t.Cleanup(httpServer.Close)
	config := mcp.Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
	if err := config.Save(
		t.Context(),
		"fixture",
		mcp.Server{Transport: "http", URL: httpServer.URL},
	); err != nil {
		t.Fatal(err)
	}
	manager, err := mcp.Open(t.Context(), config, os.Environ(), os.Getenv)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := manager.Close(); err != nil {
			t.Error(err)
		}
	})
	var name string
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		func(llm.Request) (llm.Response, error) {
			spec, err := manager.Select(t.Context(), "fixture", "echo")
			name = spec.Name
			return llm.Response{
				Message: llm.Message{
					Role: llm.Assistant,
					ToolCalls: []llm.ToolCall{
						{ID: "pending", Name: name, Arguments: json.RawMessage(`{}`)},
					},
				},
			}, err
		},
		func(llm.Request) (llm.Response, error) {
			return llm.Response{
				Message: llm.Message{
					Role: llm.Assistant,
					ToolCalls: []llm.ToolCall{
						{ID: "active", Name: name, Arguments: json.RawMessage(`{}`)},
					},
				},
			}, nil
		},
		text("done"),
	}}
	l := loop(provider)
	l.Tools = l.Tools.WithMCP(manager)
	h := &identityHost{t: t}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	if h.records[0].MCPCalls != nil {
		t.Fatal("pending call captured identity")
	}
	if got := h.records[2].MCPCalls["active"]; got != (event.MCPCall{Server: "fixture", Tool: "echo"}) {
		t.Fatalf("active identity: %+v", got)
	}
	for _, role := range []string{llm.User, llm.Tool} {
		if got := l.mcpCalls(
			llm.Message{Role: role, ToolCalls: []llm.ToolCall{{ID: "ignored", Name: name}}},
		); got != nil {
			t.Fatalf("nonassistant identity: %+v", got)
		}
	}
	if got := l.mcpCalls(
		llm.Message{
			Role: llm.Assistant,
			ToolCalls: []llm.ToolCall{
				{ID: "builtin", Name: "read_file"},
				{ID: "unknown", Name: "unknown"},
			},
		},
	); got != nil {
		t.Fatalf("non-MCP identities: %+v", got)
	}
	for _, r := range provider.requests {
		data, err := json.Marshal(r.Messages)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(string(data), "mcp_calls") {
			t.Fatalf("provider leak: %s", data)
		}
	}
}

type identityHost struct {
	host
	t *testing.T
}

func (h *identityHost) Approve(_ context.Context, c llm.ToolCall, _ string) (bool, error) {
	if c.ID == "active" && h.records[len(h.records)-1].MCPCalls[c.ID].Server != "fixture" {
		h.t.Error("identity missing before approval")
	}
	return false, nil
}
