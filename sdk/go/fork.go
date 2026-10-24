package client

import (
	"context"
	"net/http"

	"github.com/cirocosta/ev/sdk/go/api"
)

// Fork creates an idle conversation through the source message at request.Seq.
// Reusing request.ID makes retries safe after an uncertain response.
func (c *Client) Fork(
	ctx context.Context,
	source string,
	request api.ForkRequest,
) (api.SessionInfo, error) {
	var info api.SessionInfo
	err := c.call(ctx, http.MethodPost, "/v1/sessions/"+source+"/fork", request, &info)
	return info, err
}
