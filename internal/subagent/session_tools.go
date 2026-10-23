package subagent

import (
	"cmp"
	"context"
	"errors"
	"slices"

	"github.com/cirocosta/ev/internal/tool"
)

// QuerySession reuses trusted machine resolution only, never child startup,
// task submission, controller claiming, live following or an arbitrary URL.
func (r *Runner) QuerySession(
	ctx context.Context,
	request tool.SessionQuery,
) (tool.SessionReply, error) {
	target, err := r.target(
		ctx,
		tool.CallFrom(ctx),
		tool.SubagentRequest{Machine: cmp.Or(request.Target.Via, request.Target.Machine)},
	)
	if err != nil {
		return tool.SessionReply{}, err
	}
	info, err := target.client.Check(ctx)
	if err != nil {
		return tool.SessionReply{}, err
	}
	if !slices.Contains(info.Capabilities, "session-tools") {
		return tool.SessionReply{}, errors.New(
			"target server does not support session tools; update it before retrying",
		)
	}
	out, err := target.client.QuerySession(ctx, request)
	if err != nil {
		return out, err
	}
	out.Via = target.machine
	// Stable identity is independent of the caller-local route (notably SSH).
	for i := range out.Sessions {
		out.Sessions[i].Via = target.machine
	}
	for i := range out.Records {
		out.Records[i].Ref.Via = target.machine
	}
	return out, nil
}
