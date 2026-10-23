package subagent

import (
	"context"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/tool"
)

func TestRequiredChildApprovalCannotUseFullAccessShortcut(t *testing.T) {
	ordinary, mandatory := 0, 0
	w := &waiter{call: tool.Call{
		ID:          "c",
		Permissions: event.FullAccess,
		Approve:     func(context.Context, string) (bool, error) { ordinary++; return true, nil },
		Confirm:     func(context.Context, llm.ToolCall, string) (bool, error) { mandatory++; return false, nil },
	}}
	approved, err := w.relayDecision(
		t.Context(),
		event.Approval{Required: true},
		"inspect unrelated session",
	)
	if err != nil || approved || ordinary != 0 || mandatory != 1 {
		t.Fatalf(
			"mandatory approval bypassed: approved=%v err=%v ordinary=%d mandatory=%d",
			approved,
			err,
			ordinary,
			mandatory,
		)
	}
	w.call.Confirm = nil
	if approved, err := w.relayDecision(
		t.Context(),
		event.Approval{Required: true},
		"inspect",
	); err == nil ||
		approved {
		t.Fatal("missing mandatory callback fell back to full-access")
	}
}

func TestSessionTransportKeepsIdentityAndDiscoveryRouteSeparate(t *testing.T) {
	w := newWorld(t)
	id := event.NewID()
	if _, err := w.xps(t, "create").Create(t.Context(), server.CreateRequest{ID: id}); err != nil {
		t.Fatal(err)
	}
	ctx := tool.WithCall(t.Context(), newCall(t, "query"))
	out, err := w.runner.QuerySession(
		ctx,
		tool.SessionQuery{
			Action: "describe",
			Target: event.SessionAddress{Machine: "xps", Session: id},
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	if len(out.Sessions) != 1 || out.Sessions[0].Via != "xps" || out.Sessions[0].Machine == "" {
		t.Fatalf("lost canonical identity or route: %+v", out)
	}
	address := out.Sessions[0].SessionAddress
	again, err := w.runner.QuerySession(ctx, tool.SessionQuery{Action: "read", Target: address})
	if err != nil || len(again.Sessions) != 1 {
		t.Fatalf("canonical identity cannot route back: %+v %v", again, err)
	}
	address.Machine = "different-server"
	if _, err := w.runner.QuerySession(
		ctx,
		tool.SessionQuery{Action: "read", Target: address},
	); err == nil ||
		!strings.Contains(err.Error(), "different machine") {
		t.Fatalf("retargeted identity accepted: %v", err)
	}
}
