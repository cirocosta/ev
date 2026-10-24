package tool

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/mcp"
	"github.com/cirocosta/ev/internal/shell"
)

func TestReadStructuredWindow(t *testing.T) {
	for _, tc := range []struct {
		name, text, args, content, native string
		truncated                         bool
	}{
		{"json", "{\n\"key\": 42\n}\n", `{"path":"input"}`, "{\n\"key\": 42\n}\n", "1: {\n2: \"key\": 42\n3: }\n", false},
		{"window", "secret\nvalue\r\nlast", `{"path":"input","start_line":2,"line_count":1}`, "value\r\n", "2: value\r\n[more lines available; next start_line=3]\n", true},
		{"past end", "one\n", `{"path":"input","start_line":5}`, "", "[the file has 1 lines]", false},
		{"empty", "", `{"path":"input"}`, "", "[the file has 0 lines]", false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			if err := os.WriteFile(
				filepath.Join(dir, "input"),
				[]byte(tc.text),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			result := New(
				dir,
				nil,
				nil,
			).Run(WithCall(context.Background(), Call{Structured: true}), llm.ToolCall{Name: "read_file", Arguments: json.RawMessage(tc.args)})
			native := New(
				dir,
				nil,
				nil,
			).Run(context.Background(), llm.ToolCall{Name: "read_file", Arguments: json.RawMessage(tc.args)})
			if native.Data != nil || native.Text != result.Text || native.Failed != result.Failed {
				t.Fatalf("ordinary output changed: %+v", native)
			}
			var data struct {
				Content   string
				Truncated bool
				Path      string
			}
			if err := json.Unmarshal(result.Data, &data); err != nil {
				t.Fatal(err)
			}
			if result.Failed || result.Text != tc.native || data.Content != tc.content ||
				data.Truncated != tc.truncated ||
				data.Path != filepath.Join(dir, "input") {
				t.Fatalf("result=%+v data=%+v", result, data)
			}
		})
	}
}

func TestReadStructuredBound(t *testing.T) {
	dir := t.TempDir()
	for _, size := range []int{100 << 10, 2 << 20} {
		text := strings.Repeat("x", size)
		if err := os.WriteFile(filepath.Join(dir, "input"), []byte(text), 0o600); err != nil {
			t.Fatal(err)
		}
		result := New(
			dir,
			nil,
			nil,
		).Run(WithCall(context.Background(), Call{Structured: true}), llm.ToolCall{Name: "read_file", Arguments: json.RawMessage(`{"path":"input"}`)})
		if result.Failed || result.Text != Cap("1: "+text+"\n") || !json.Valid(result.Data) ||
			len(result.Data) > 1<<20 {
			t.Fatalf("incorrect bounded result")
		}
		var data map[string]any
		if err := json.Unmarshal(result.Data, &data); err != nil {
			t.Fatal(err)
		}
		if size < 1<<20 && data["content"] != text {
			t.Fatal("machine content was presentation capped")
		}
		if size > 1<<20 && (data["error"] == nil || data["truncated"] != true) {
			t.Fatal("oversize not explicit")
		}
	}
}

func TestShellStructuredData(t *testing.T) {
	shells := shell.New(nil)
	defer shells.Close()
	set := New(t.TempDir(), shells, nil)
	for _, args := range []string{`{"action":"run","command":"printf hello"}`, `{"action":"list"}`} {
		result := set.Run(
			WithCall(context.Background(), Call{Structured: true}),
			llm.ToolCall{Name: "shell", Arguments: json.RawMessage(args)},
		)
		if result.Failed || !json.Valid(result.Data) || string(result.Data) != result.Text {
			t.Fatalf("native output changed: %+v", result)
		}
	}
	call := llm.ToolCall{Name: "shell", Arguments: json.RawMessage(`{"action":"list"}`)}
	structured := set.Run(WithCall(context.Background(), Call{Structured: true}), call)
	native := set.Run(context.Background(), call)
	if native.Failed || native.Data != nil || native.Text != structured.Text {
		t.Fatalf("ordinary output changed: %+v structured=%+v", native, structured)
	}
}

func TestMCPStructuredOptIn(t *testing.T) {
	server := sdk.NewServer(&sdk.Implementation{Name: "fixture", Version: "1"}, nil)
	server.AddTool(&sdk.Tool{Name: "echo", InputSchema: json.RawMessage(`{"type":"object"}`)},
		func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
			return &sdk.CallToolResult{
				Content:           []sdk.Content{&sdk.TextContent{Text: "effect"}},
				StructuredContent: map[string]any{"ok": true},
			}, nil
		})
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
	t.Cleanup(func() { _ = manager.Close() })
	spec, err := manager.Select(t.Context(), "fixture", "echo")
	if err != nil {
		t.Fatal(err)
	}
	set := New(t.TempDir(), nil, nil).WithMCP(manager)
	set.Specs()
	call := llm.ToolCall{Name: spec.Name, Arguments: json.RawMessage(`{}`)}
	structured := set.Run(WithCall(t.Context(), Call{Structured: true}), call)
	native := set.Run(t.Context(), call)
	if structured.Failed || string(structured.Data) != `{"ok":true}` ||
		native.Failed || native.Data != nil || native.Text != structured.Text {
		t.Fatalf("native=%+v structured=%+v", native, structured)
	}
}

func TestReadStructuredEncodedBound(t *testing.T) {
	for _, content := range []string{strings.Repeat("<", 200<<10), strings.Repeat("x", 1<<20)} {
		dir := t.TempDir()
		if err := os.WriteFile(filepath.Join(dir, "input"), []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
		result := New(
			dir,
			nil,
			nil,
		).Run(WithCall(t.Context(), Call{Structured: true}), llm.ToolCall{
			Name: "read_file", Arguments: json.RawMessage(`{"path":"input"}`),
		})
		var data struct {
			Error     string
			Truncated bool
		}
		if err := json.Unmarshal(result.Data, &data); err != nil {
			t.Fatal(err)
		}
		if result.Failed || result.Text != Cap("1: "+content+"\n") || data.Error == "" ||
			!data.Truncated {
			t.Fatal("encoding and metadata must count toward the bound")
		}
	}
}
