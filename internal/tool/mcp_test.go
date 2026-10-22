package tool

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"testing"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/mcp"
)

func TestMCPIdentityActivePendingAndBuiltin(t *testing.T) {
	server := sdk.NewServer(&sdk.Implementation{Name: "fixture", Version: "1"}, nil)
	server.AddTool(
		&sdk.Tool{Name: "echo", InputSchema: json.RawMessage(`{"type":"object"}`)},
		func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
			t.Error("identity lookup executed remote tool")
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
	spec, err := manager.Select(t.Context(), "fixture", "echo")
	if err != nil {
		t.Fatal(err)
	}
	s, _ := newSet(t)
	s = s.WithMCP(manager)
	if _, ok := s.MCPIdentity(spec.Name); ok {
		t.Fatal("pending identity exposed")
	}
	if _, _, ok := manager.Lookup(spec.Name); ok {
		t.Fatal("identity lookup promoted pending selection")
	}
	s.Specs()
	for _, name := range []string{spec.Name, "mcp_search", "mcp_select_tool"} {
		if s.ReadKey(llm.ToolCall{Name: name}) != "" {
			t.Fatalf("MCP tool %q opted into parallel reads", name)
		}
	}
	if got, ok := s.MCPIdentity(
		spec.Name,
	); !ok ||
		got != (event.MCPCall{Server: "fixture", Tool: "echo"}) {
		t.Fatalf("active identity = %+v %v", got, ok)
	}
	s.tools = append(s.tools, Tool{Spec: llm.ToolSpec{Name: spec.Name}})
	if _, ok := s.MCPIdentity(spec.Name); ok {
		t.Fatal("builtin collision acquired remote identity")
	}
	for _, name := range []string{"unknown", "mcp_search", "mcp_select_tool", "read_file"} {
		if _, ok := s.MCPIdentity(name); ok {
			t.Fatalf("identity for %q", name)
		}
	}
	plain, _ := newSet(t)
	if _, ok := plain.MCPIdentity(spec.Name); ok {
		t.Fatal("identity without MCP")
	}
}
