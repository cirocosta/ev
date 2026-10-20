package mcp

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/cirocosta/ev/internal/llm"
)

func TestCatalogRejectsInvalidAndDuplicateSchemas(t *testing.T) {
	for _, tool := range []*sdk.Tool{nil, {Name: "null", InputSchema: nil}, {Name: "boolean", InputSchema: true}, {Name: "array", InputSchema: map[string]any{"type": "array"}}, {Name: "large", InputSchema: map[string]any{"type": "object", "description": strings.Repeat("x", 128<<10)}}} {
		if _, err := catalogSpec("fixture", tool); err == nil {
			t.Fatalf("invalid tool accepted: %#v", tool)
		}
	}
	tools := map[string]llm.ToolSpec{}
	valid := &sdk.Tool{Name: "echo", InputSchema: map[string]any{"type": "object"}}
	if _, err := appendCatalog(tools, []*sdk.Tool{valid, valid}, "fixture", 0); err == nil {
		t.Fatal("duplicate name accepted")
	}
}

func TestRuntimeSelectionBudgetAndOwnedSchemas(t *testing.T) {
	m, _, server, _ := runtimeFixture(t)
	ctx := context.Background()
	for _, name := range []string{"first", "second", "third"} {
		server.AddTool(
			&sdk.Tool{
				Name: name,
				InputSchema: map[string]any{
					"type":        "object",
					"description": strings.Repeat("x", 96<<10),
				},
			},
			nil,
		)
	}
	first, err := m.Select(ctx, "fixture", "first")
	if err != nil {
		t.Fatal(err)
	}
	first.Parameters[0] = 'x'
	advertised := m.Definitions()
	if len(advertised) != 1 || !json.Valid(advertised[0].Parameters) {
		t.Fatal("caller mutated stored schema")
	}
	advertised[0].Parameters[0] = 'x'
	if _, err = m.Select(ctx, "fixture", "second"); err != nil {
		t.Fatal(err)
	}
	if _, err = m.Select(ctx, "fixture", "third"); err == nil {
		t.Fatal("selected schema budget exceeded")
	}
	if len(m.Definitions()) != 2 {
		t.Fatal("selection lost on budget rejection")
	}
}

func TestRuntimeStableNameAndResultBounds(t *testing.T) {
	name := toolName(strings.Repeat("s", 32), "remote / name with spaces")
	if len(name) > 64 || name != toolName(strings.Repeat("s", 32), "remote / name with spaces") {
		t.Fatalf("invalid stable tool name %q", name)
	}
	text, _, err := projectResult(
		&sdk.CallToolResult{
			Content: []sdk.Content{&sdk.TextContent{Text: strings.Repeat("x", 128<<10)}},
		},
	)
	if err != nil || len(text) > 64<<10 || !strings.HasSuffix(text, "[MCP result truncated]") {
		t.Fatalf("result bound: %d %v", len(text), err)
	}
}
