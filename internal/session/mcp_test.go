package session

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/mcp"
)

func sessionMCP(t *testing.T, h *harness) (*atomic.Int32, mcp.Config) {
	t.Helper()
	calls := &atomic.Int32{}
	server := sdk.NewServer(&sdk.Implementation{Name: "fixture", Version: "1"}, nil)
	server.AddTool(&sdk.Tool{
		Name: "fetch", Description: "Fetch a fixture issue",
		InputSchema: json.RawMessage(`{"type":"object","properties":{}}`),
	}, func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		calls.Add(1)
		return &sdk.CallToolResult{
			Content: []sdk.Content{&sdk.TextContent{Text: "fixture issue"}},
		}, nil
	})
	server.AddTool(&sdk.Tool{
		Name: "fail", Description: "Return a fixture failure",
		InputSchema: json.RawMessage(`{"type":"object","properties":{}}`),
	}, func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		calls.Add(1)
		return &sdk.CallToolResult{
			IsError: true,
			Content: []sdk.Content{&sdk.TextContent{Text: "fixture failure"}},
		}, nil
	})
	httpServer := httptest.NewServer(sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server {
		return server
	}, &sdk.StreamableHTTPOptions{JSONResponse: true, Stateless: true}))
	t.Cleanup(httpServer.Close)
	cfg := mcp.Config{ProfileDir: t.TempDir(), Workspace: h.dir}
	if err := cfg.Save(
		t.Context(),
		"fixture",
		mcp.Server{Transport: "http", URL: httpServer.URL},
	); err != nil {
		t.Fatal(err)
	}
	h.manager.deps.ConfigDir = cfg.ProfileDir
	return calls, cfg
}

func selectedMCP(t *testing.T, r llm.Request) string {
	t.Helper()
	for _, tool := range r.Tools {
		if strings.HasPrefix(tool.Name, "mcp__fixture__") {
			return tool.Name
		}
	}
	t.Fatal("selected MCP schema was not advertised on next request")
	return ""
}

func callSelectedMCP(t *testing.T) step {
	return func(_ context.Context, r llm.Request, _ llm.Stream) (llm.Response, error) {
		name := selectedMCP(t, r)
		return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{
			ID: "fetch", Name: name, Arguments: json.RawMessage(`{}`),
		}}}}, nil
	}
}

func TestMCPApprovalDenialAndTurnReset(t *testing.T) {
	h := newHarness(t,
		call("mcp_select_tool", `{"server":"fixture","tool":"fetch"}`),
		callSelectedMCP(t), say("denied"),
		say("new turn"),
	)
	calls, _ := sessionMCP(t, h)
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "fetch issue")
	approval := await(t, sub, event.TypeApproval).Approval
	if !strings.Contains(approval.Effect, `server "fixture" tool "fetch"`) || calls.Load() != 0 {
		t.Fatalf("approval = %+v, calls = %d", approval, calls.Load())
	}
	if err := s.Decide("a", event.Decision{Approval: approval.ID}); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	if calls.Load() != 0 {
		t.Fatalf("denied call executed %d times", calls.Load())
	}
	if result := mcpRecordedResult(t, s); !result.Failed {
		t.Fatalf("denied result was not recorded as failed: %+v", result)
	}
	submit(t, s, "a", event.Queue, "next")
	await(t, sub, event.TypeTurnEnd)
	for _, tool := range h.model.request(3).Tools {
		if strings.HasPrefix(tool.Name, "mcp__") {
			t.Fatalf("selection survived turn boundary: %s", tool.Name)
		}
	}
}

func TestMCPApprovedCallRecordsResult(t *testing.T) {
	h := newHarness(
		t,
		call("mcp_select_tool", `{"server":"fixture","tool":"fetch"}`),
		callSelectedMCP(t),
		say("done"),
	)
	calls, _ := sessionMCP(t, h)
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "fetch")
	approval := await(t, sub, event.TypeApproval).Approval
	if err := s.Decide("a", event.Decision{Approval: approval.ID, Approved: true}); err != nil {
		t.Fatal(err)
	}
	end := await(t, sub, event.TypeTurnEnd)
	if end.TurnEnd.Status != event.Done || calls.Load() != 1 {
		t.Fatalf("end = %+v; calls = %d", end.TurnEnd, calls.Load())
	}
	result := mcpRecordedResult(t, s)
	if result.Failed || result.Text != "fixture issue" {
		t.Fatalf("recorded result = %+v", result)
	}
}

func mcpRecordedResult(t *testing.T, s *Session) event.Message {
	t.Helper()
	for _, message := range messages(s) {
		if message.Role == llm.Tool && message.ToolCallID == "fetch" {
			return message
		}
	}
	t.Fatal("MCP result missing from session events")
	return event.Message{}
}

func TestMCPServerErrorIsRecordedAsFailure(t *testing.T) {
	h := newHarness(t,
		call("mcp_select_tool", `{"server":"fixture","tool":"fail"}`),
		callSelectedMCP(t), say("done"),
	)
	calls, _ := sessionMCP(t, h)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "fetch")
	await(t, sub, event.TypeTurnEnd)
	result := mcpRecordedResult(t, s)
	if calls.Load() != 1 || !result.Failed || result.Text != "fixture failure" {
		t.Fatalf("calls = %d; result = %+v", calls.Load(), result)
	}
}

func TestMCPDefinitionChangesWhileApprovalWaits(t *testing.T) {
	h := newHarness(
		t,
		call("mcp_select_tool", `{"server":"fixture","tool":"fetch"}`),
		callSelectedMCP(t),
		say("blocked"),
	)
	calls, cfg := sessionMCP(t, h)
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "fetch")
	approval := await(t, sub, event.TypeApproval).Approval
	entries, err := cfg.List(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	changed := entries[0].Server
	changed.Headers = map[string]string{"X-Changed": "replacement"}
	if err := cfg.Save(t.Context(), "fixture", changed); err != nil {
		t.Fatal(err)
	}
	if err := s.Decide("a", event.Decision{Approval: approval.ID, Approved: true}); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	if calls.Load() != 0 {
		t.Fatal("selected call executed against changed definition")
	}
	result := mcpRecordedResult(t, s)
	if !result.Failed || !strings.Contains(result.Text, "changed") {
		t.Fatalf("result = %+v", result)
	}
}

func TestMCPSelectCannotCallInSameResponse(t *testing.T) {
	sum := sha256.Sum256([]byte("fetch"))
	guessed := "mcp__fixture__" + hex.EncodeToString(sum[:12])
	batch := func(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
		return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{
			{
				ID:        "select",
				Name:      "mcp_select_tool",
				Arguments: json.RawMessage(`{"server":"fixture","tool":"fetch"}`),
			},
			{ID: "guessed", Name: guessed, Arguments: json.RawMessage(`{}`)},
		}}}, nil
	}
	h := newHarness(t, batch, say("blocked"))
	calls, _ := sessionMCP(t, h)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "select and guess")
	await(t, sub, event.TypeTurnEnd)
	if calls.Load() != 0 {
		t.Fatal("unadvertised call executed in selection response")
	}
	messages := h.model.request(1).Messages
	if last := messages[len(messages)-1]; !strings.Contains(last.Text, "unknown tool") {
		t.Fatalf("guessed result = %+v", last)
	}
}

func TestMCPBlockedHandshakeDoesNotOwnSessionMutex(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	var signaled atomic.Bool
	fixture := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		if signaled.CompareAndSwap(false, true) {
			close(started)
		}
		select {
		case <-r.Context().Done():
		case <-release:
		}
	}))
	defer fixture.Close()
	defer close(release)
	h := newHarness(t, call("mcp_search", `{"query":"issue"}`))
	h.manager.deps.ConfigDir = t.TempDir()
	cfg := mcp.Config{ProfileDir: h.manager.deps.ConfigDir, Workspace: h.dir}
	if err := cfg.Save(
		t.Context(),
		"blocked",
		mcp.Server{Transport: "http", URL: fixture.URL},
	); err != nil {
		t.Fatal(err)
	}
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "discover")
	select {
	case <-started:
	case <-time.After(5 * time.Second):
		t.Fatal("MCP handshake did not start")
	}
	responsive := make(chan Info, 1)
	go func() { responsive <- s.Info() }()
	select {
	case info := <-responsive:
		if err := s.Interrupt("a", info.Turn); err != nil {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		t.Fatal("MCP handshake blocked session owner")
	}
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Interrupted {
		t.Fatalf("end = %+v", end)
	}
}

func TestMCPExternalRuntimeIgnoresMalformedConfiguration(t *testing.T) {
	h := newHarness(t)
	h.manager.deps.ConfigDir = t.TempDir()
	if err := os.WriteFile(
		filepath.Join(h.manager.deps.ConfigDir, "mcp.json"),
		[]byte(`invalid`),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	runtime := recordingRuntime{turns: make(chan agent.Turn, 1)}
	h.manager.deps.Runtime = func(event.Settings) (agent.Runtime, error) { return runtime, nil }
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "external")
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
		t.Fatalf("external runtime touched MCP config: %+v", end)
	}
}

func TestMCPForeignProjectFileLeavesNativeTurnsAlone(t *testing.T) {
	h := newHarness(t, say("done"))
	h.manager.deps.ConfigDir = t.TempDir()
	foreign := `{"mcpServers":{"x":{"type":"stdio","command":"x"}}}`
	if err := os.WriteFile(filepath.Join(h.dir, ".mcp.json"), []byte(foreign), 0o644); err != nil {
		t.Fatal(err)
	}
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "hi")
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
		t.Fatalf("end = %+v", end)
	}
	for _, tool := range h.model.request(0).Tools {
		if strings.HasPrefix(tool.Name, "mcp") {
			t.Fatalf("advertised %s without usable servers", tool.Name)
		}
	}
}

func TestMCPBrokenProfileIsReportedBySearch(t *testing.T) {
	h := newHarness(t, call("mcp_search", `{"query":""}`), say("done"))
	h.manager.deps.ConfigDir = t.TempDir()
	path := filepath.Join(h.manager.deps.ConfigDir, "mcp.json")
	if err := os.WriteFile(path, []byte(`{"servers":`), 0o600); err != nil {
		t.Fatal(err)
	}
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "search")
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
		t.Fatalf("end = %+v", end)
	}
	messages := h.model.request(1).Messages
	if last := messages[len(messages)-1]; !strings.Contains(last.Text, path) {
		t.Fatalf("search result = %+v", last)
	}
}
