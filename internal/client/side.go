package client

import (
	"context"
	"net/http"

	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

// SideQuestion asks once without steering or changing the session's log.
func (c *Client) SideQuestion(
	ctx context.Context,
	id, question string,
) (session.SideAnswer, error) {
	var answer session.SideAnswer
	err := c.callWith(ctx, c.side, http.MethodPost, "/v1/sessions/"+id+"/side-question",
		server.SideQuestionRequest{Question: question}, &answer)
	return answer, err
}
