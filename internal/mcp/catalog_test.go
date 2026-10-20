package mcp

import (
	"context"
	"encoding/json"
	"regexp"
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

func TestToolNamesStayReadableAndValid(t *testing.T) {
	long := strings.Repeat("s", 32)
	valid := regexp.MustCompile(`^[A-Za-z0-9_-]{1,64}$`)
	for _, tc := range []struct{ server, remote, want string }{
		{"jira", "getJiraIssue", "mcp__jira__getJiraIssue"},
		{"jira", "get-issue_2", "mcp__jira__get-issue_2"},
		{"jira", "remote / name", ""},
		{long, "remote / name with spaces", ""},
		{long, strings.Repeat("a", 40), ""},
	} {
		name := toolName(tc.server, tc.remote)
		if !valid.MatchString(name) || name != toolName(tc.server, tc.remote) {
			t.Fatalf("invalid or unstable tool name %q", name)
		}
		if tc.want != "" && name != tc.want {
			t.Fatalf("toolName(%q, %q) = %q, want %q", tc.server, tc.remote, name, tc.want)
		}
	}
	for _, server := range []string{"a__b", "a_", "_a", "a-", "a_-b", strings.Repeat("s", 33)} {
		if ValidateServer(server, Server{Transport: "stdio", Command: "x"}) == nil {
			t.Fatalf("accepted server name %q", server)
		}
	}
	if ValidateServer("a-b_c2", Server{Transport: "stdio", Command: "x"}) != nil {
		t.Fatal("rejected server name a-b_c2")
	}
	if toolName("s", "a b") == toolName("s", "a_b") ||
		toolName("s", "a b") == toolName("s", "a.b") {
		t.Fatal("cleaned names collide")
	}
}
