package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/cirocosta/ev/internal/llm"
)

func catalog(
	ctx context.Context,
	session *sdk.ClientSession,
	e Entry,
) (map[string]llm.ToolSpec, error) {
	ctx, cancel := context.WithTimeout(ctx, e.Server.OperationTimeout())
	defer cancel()
	tools := map[string]llm.ToolSpec{}
	seen := map[string]bool{}
	cursor := ""
	total := 0
	for range 32 {
		result, err := session.ListTools(ctx, &sdk.ListToolsParams{Cursor: cursor})
		if err != nil {
			return nil, safeError(ctx, e.Name, "catalog unavailable", err)
		}
		added, err := appendCatalog(tools, result.Tools, e.Name, total)
		if err != nil {
			return nil, safeError(ctx, e.Name, "invalid, duplicate or oversized catalog")
		}
		total = added
		cursor = result.NextCursor
		if cursor == "" {
			return tools, nil
		}
		if seen[cursor] {
			return nil, safeError(ctx, e.Name, "repeated catalog cursor")
		}
		seen[cursor] = true
	}
	return nil, safeError(ctx, e.Name, "catalog page limit exceeded")
}

func catalogSpec(server string, t *sdk.Tool) (llm.ToolSpec, error) {
	if t == nil || t.Name == "" || len(t.Name) > 1024 || len(t.Description) > 16<<10 {
		return llm.ToolSpec{}, errors.New("invalid tool")
	}
	raw, err := json.Marshal(t.InputSchema)
	if err != nil || len(raw) > 128<<10 {
		return llm.ToolSpec{}, errors.New("invalid schema")
	}
	var schema map[string]any
	if json.Unmarshal(raw, &schema) != nil || schema == nil || schema["type"] != "object" {
		return llm.ToolSpec{}, errors.New("schema must describe an object")
	}
	return llm.ToolSpec{
		Name:        toolName(server, t.Name),
		Description: t.Description,
		Parameters:  raw,
	}, nil
}

func projectResult(r *sdk.CallToolResult) (string, bool, error) {
	if r == nil {
		return "", false, errors.New("MCP returned an empty result")
	}
	raw, err := json.Marshal(r)
	if err != nil || len(raw) > maxMessage {
		return "", false, errors.New("MCP result exceeds limit")
	}
	parts := []string{}
	for _, c := range r.Content {
		if text, ok := c.(*sdk.TextContent); ok {
			parts = append(parts, text.Text)
		} else {
			parts = append(
				parts,
				fmt.Sprintf(
					"[unsupported MCP content %T; binary/resource content was not fetched or rendered]",
					c,
				),
			)
		}
	}
	if r.StructuredContent != nil {
		b, _ := json.Marshal(r.StructuredContent)
		parts = append(parts, string(b))
	}
	text := strings.Join(parts, "\n")
	if len(text) > 64<<10 {
		const marker = "\n[MCP result truncated]"
		text = text[:(64<<10)-len(marker)] + marker
	}
	return text, r.IsError, nil
}

func appendCatalog(
	tools map[string]llm.ToolSpec,
	page []*sdk.Tool,
	server string,
	total int,
) (int, error) {
	for _, tool := range page {
		spec, err := catalogSpec(server, tool)
		if err != nil {
			return total, err
		}
		if _, ok := tools[tool.Name]; ok || stableCollision(tools, spec.Name) {
			return total, errors.New("duplicate tool")
		}
		total += len(spec.Parameters) + len(spec.Description)
		if len(tools) >= 1024 || total > 1<<20 {
			return total, errors.New("catalog limit exceeded")
		}
		tools[tool.Name] = spec
	}
	return total, nil
}

func stableCollision(tools map[string]llm.ToolSpec, name string) bool {
	for _, s := range tools {
		if s.Name == name {
			return true
		}
	}
	return false
}
