package client

import (
	"context"
	"net/http"

	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

// Aside creates a recorded tool-free conversation; retry with the same request.
func (c *Client) Aside(
	ctx context.Context,
	source string,
	request server.AsideRequest,
) (session.Info, error) {
	var info session.Info
	err := c.call(ctx, http.MethodPost, "/v1/sessions/"+source+"/aside", request, &info)
	return info, err
}

// CloseAside accepts durable close-after-turn intent.
func (c *Client) CloseAside(ctx context.Context, id string) (session.Info, error) {
	var info session.Info
	err := c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/aside-close", struct{}{}, &info)
	return info, err
}
