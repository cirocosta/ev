package session

import (
	"context"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestPinnedReadRejectsRouteRetargetedDuringApproval(t *testing.T) {
	origin, a, b := newHarness(t), newHarness(t), newHarness(t)
	origin.manager.deps.Machine = "origin"
	a.manager.deps.Machine = "alpha"
	b.manager.deps.Machine = "beta"
	id := event.NewID()
	for _, h := range []*harness{a, b} {
		if _, err := h.manager.Create(
			id,
			h.dir,
			nil,
			event.Settings{Permissions: event.FullAccess},
			nil,
		); err != nil {
			t.Fatal(err)
		}
	}
	transport := &retargetedFixture{target: a.manager}
	origin.manager.deps.Sessions = transport
	s := origin.create(event.FullAccess)
	ctx := peerTurn(t, s)
	call := tool.CallFrom(ctx)
	call.Confirm = func(context.Context, llm.ToolCall, string) (bool, error) {
		transport.target = b.manager
		return true, nil
	}
	ctx = tool.WithCall(ctx, call)
	if _, err := s.sessionTool(
		ctx,
		tool.SessionRequest{Action: "read", Machine: "route", Session: id},
	); err == nil {
		t.Fatal("read disclosed a replacement machine under approval for the original")
	}
}

type retargetedFixture struct{ target *Manager }

func (f *retargetedFixture) QuerySession(
	ctx context.Context,
	q tool.SessionQuery,
) (tool.SessionReply, error) {
	out, err := f.target.QuerySession(ctx, q)
	for i := range out.Sessions {
		out.Sessions[i].Via = "route"
	}
	return out, err
}

func TestAcceptedMailMustFitOneDeliveryBatch(t *testing.T) {
	mail := event.Mail{
		From: event.SessionAddress{Session: event.NewID(), Machine: "a"},
		To:   event.SessionAddress{Session: event.NewID(), Machine: "b"},
		Turn: "t",
		Call: "c",
		Key:  "k",
		Text: "update",
	}
	for i := range 4 {
		mail.Evidence = append(
			mail.Evidence,
			event.SharedEvidence{
				Ref: event.EvidenceRef{
					SessionAddress: event.SessionAddress{Session: event.NewID()},
					Seq:            uint64(i + 1),
					Digest:         strings.Repeat("a", 64),
				},
				Text: strings.Repeat("\x01", 4096),
			},
		)
	}
	mail.ID = mail.ReceiptID()
	mail.Context = mail.ModelText()
	if len(mail.Context) <= 64<<10 {
		t.Fatal("fixture must exceed delivery budget")
	}
	if err := mail.Check(); err == nil {
		t.Fatal("accepted mail can permanently block the inbox head")
	}
}

func TestRetryEvidenceMachineIdentityIsNotDropped(t *testing.T) {
	evidence := []event.SharedEvidence{
		{
			Ref: event.EvidenceRef{
				SessionAddress: event.SessionAddress{Machine: "alpha", Session: event.NewID()},
				Seq:            1,
				Digest:         strings.Repeat("a", 64),
			},
		},
	}
	refs := []event.EvidenceRef{evidence[0].Ref}
	refs[0].Machine = "beta"
	if sameEvidenceRefs(evidence, refs) {
		t.Fatal("different evidence machine accepted as an unchanged retry")
	}
}
