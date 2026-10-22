package client

import (
	"context"
	"errors"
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
	var refused *Error
	// an older server has no such route and answers a plain 404, without
	// the code an unknown session carries.
	if errors.As(err, &refused) && refused.Code == "" && refused.Text == "server answered 404" {
		return answer, errors.New(
			"this ev server cannot answer side questions; update it to use /btw",
		)
	}
	return answer, err
}
