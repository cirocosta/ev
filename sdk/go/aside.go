package client

import (
	"context"
	"net/http"

	"github.com/cirocosta/ev/sdk/go/api"
)

// Aside creates a recorded tool-free conversation; retry with the same request.
func (c *Client) Aside(
	ctx context.Context,
	source string,
	request api.AsideRequest,
) (api.SessionInfo, error) {
	var info api.SessionInfo
	err := c.call(ctx, http.MethodPost, "/v1/sessions/"+source+"/aside", request, &info)
	return info, err
}

// CloseAside accepts durable close-after-turn intent.
func (c *Client) CloseAside(ctx context.Context, id string) (api.SessionInfo, error) {
	var info api.SessionInfo
	err := c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/aside-close", struct{}{}, &info)
	return info, err
}
