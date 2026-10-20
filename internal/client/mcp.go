package client

import (
	"context"
	"encoding/json"
	"net/http"
	"net/url"

	"github.com/cirocosta/ev/internal/server"
)

func mcpPath(cwd string) string { return "/v1/mcp?cwd=" + url.QueryEscape(cwd) }

// MCPList lists redacted configuration; connect explicitly probes trusted servers.
func (c *Client) MCPList(ctx context.Context, cwd string, connect bool) (server.MCPList, error) {
	path := mcpPath(cwd)
	if connect {
		path += "&connect=1"
	}
	var result server.MCPList
	err := c.call(ctx, http.MethodGet, path, nil, &result)
	return result, err
}

// MCPShow reveals literal configuration only through a trusted local handler.
func (c *Client) MCPShow(ctx context.Context, cwd, name string) (json.RawMessage, error) {
	var result json.RawMessage
	err := c.call(
		ctx,
		http.MethodGet,
		"/v1/mcp/"+url.PathEscape(name)+"?cwd="+url.QueryEscape(cwd),
		nil,
		&result,
	)
	return result, err
}

// MCPMutate sends one mutation, without retrying an uncertain response.
func (c *Client) MCPMutate(ctx context.Context, cwd string, request server.MCPMutation) error {
	return c.call(ctx, http.MethodPost, mcpPath(cwd), request, nil)
}
