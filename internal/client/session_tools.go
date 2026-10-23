package client

import (
	"context"
	"net/http"

	"github.com/cirocosta/ev/internal/tool"
)

// QuerySession reads a finite public projection or accepts non-waking mail.
// Send retries must retain the envelope's key and content after a lost response.
func (c *Client) QuerySession(
	ctx context.Context,
	request tool.SessionQuery,
) (tool.SessionReply, error) {
	var out tool.SessionReply
	err := c.call(ctx, http.MethodPost, "/v1/session-query", request, &out)
	return out, err
}
