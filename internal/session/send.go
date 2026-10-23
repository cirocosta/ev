package session

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/tool"
)

func (m *Manager) readReceipt(
	ctx context.Context,
	q tool.SessionQuery,
	out tool.SessionReply,
) (tool.SessionReply, error) {
	if q.Mail == nil || q.Mail.To.Session != q.Target.Session || q.Mail.ID != q.Mail.ReceiptID() {
		return out, errors.New("receipt lookup requires a canonical sender/key/recipient")
	}
	events, _, err := m.passiveEvents(ctx, q.Target.Session)
	if err != nil {
		return out, err
	}
	for _, e := range events {
		if mail := e.Mail; mail != nil && mail.ID == q.Mail.ID {
			out.Mail = mail
			break
		}
	}
	return out, nil
}

func (s *Session) sharedEvidence(
	ctx context.Context,
	refs []event.EvidenceRef,
) ([]event.SharedEvidence, error) {
	var out []event.SharedEvidence
	bytes := 0
	for _, ref := range canonicalEvidenceRefs(refs, s.deps.machine()) {
		record, err := s.resolveEvidence(ctx, ref)
		if err != nil {
			return nil, err
		}
		bytes += len(record.Text)
		if bytes > 16<<10 {
			return nil, errors.New("shared evidence exceeds 16 KiB; select fewer records")
		}
		out = append(
			out,
			event.SharedEvidence{
				Ref:       record.Ref,
				Role:      record.Role,
				Text:      record.Text,
				Truncated: record.Truncated,
			},
		)
	}
	return out, nil
}

func (s *Session) resolveEvidence(
	ctx context.Context,
	ref event.EvidenceRef,
) (tool.PublicRecord, error) {
	peer, err := s.describePeer(ctx, ref.SessionAddress)
	if err != nil {
		return tool.PublicRecord{}, err
	}
	if err := s.authorizePeer(
		ctx,
		"read",
		peer,
		fmt.Sprintf("share evidence at sequence %d", ref.Seq),
		false,
	); err != nil {
		return tool.PublicRecord{}, err
	}
	reply, err := s.peerQuery(
		ctx,
		tool.SessionQuery{
			Action: "read",
			Target: peer.SessionAddress,
			After:  ref.Seq - 1,
			Limit:  1,
		},
	)
	if err != nil {
		return tool.PublicRecord{}, err
	}
	if len(reply.Records) != 1 || reply.Records[0].Ref.Seq != ref.Seq ||
		reply.Records[0].Ref.Digest != ref.Digest || reply.Records[0].Ref.Machine != ref.Machine {
		return tool.PublicRecord{}, errors.New(
			"evidence reference no longer matches the recorded public projection",
		)
	}
	return reply.Records[0], nil
}

type outgoingPeer struct {
	peer tool.PeerSession
	to   event.SessionAddress
	err  error
}

func (s *Session) resolveRecipients(
	ctx context.Context,
	recipients []event.SessionAddress,
) ([]outgoingPeer, error) {
	out := make([]outgoingPeer, 0, len(recipients))
	seen := make(map[event.SessionAddress]bool)
	for _, to := range recipients {
		peer, err := s.describePeer(ctx, to)
		identity := peer.SessionAddress
		identity.Via = ""
		if err == nil && seen[identity] {
			return nil, errors.New("recipient aliases resolve to the same session; select it once")
		}
		seen[identity] = true
		out = append(out, outgoingPeer{peer: peer, to: to, err: err})
	}
	return out, nil
}

func (s *Session) mailEnvelope(
	ctx context.Context,
	r tool.SessionRequest,
	to event.SessionAddress,
	evidence []event.SharedEvidence,
) event.Mail {
	call := tool.CallFrom(ctx)
	mail := event.Mail{
		Key:      r.Key,
		From:     event.SessionAddress{Machine: s.deps.machine(), Session: call.Session},
		To:       to,
		Turn:     call.Turn,
		Call:     call.ID,
		Text:     r.Text,
		Evidence: evidence,
	}
	mail.ID = mail.ReceiptID()
	mail.Context = mail.ModelText()
	return mail
}

// retryEvidence consults receipts before the source: accepted excerpts remain
// retryable after source deletion or a lost response, without granting new reads.
func (s *Session) retryEvidence(
	ctx context.Context,
	r tool.SessionRequest,
	peers []outgoingPeer,
) ([]event.SharedEvidence, bool, error) {
	refs := canonicalEvidenceRefs(r.Evidence, s.deps.machine())
	for _, peer := range peers {
		if peer.err != nil {
			continue
		}
		probe := s.mailEnvelope(ctx, r, peer.peer.SessionAddress, nil)
		reply, err := s.peerQuery(
			ctx,
			tool.SessionQuery{Action: "receipt", Target: peer.peer.SessionAddress, Mail: &probe},
		)
		if err != nil || reply.Mail == nil {
			continue
		}
		old := reply.Mail
		if old.Text != r.Text || !sameEvidenceRefs(old.Evidence, refs) {
			return nil, false, errors.New(
				"mail key was already accepted with different content or evidence",
			)
		}
		return old.Evidence, true, nil
	}
	return nil, false, nil
}

func canonicalEvidenceRefs(refs []event.EvidenceRef, machine string) []event.EvidenceRef {
	out := append([]event.EvidenceRef(nil), refs...)
	for i := range out {
		if out[i].Machine == "" {
			out[i].Machine = machine
		}
	}
	return out
}

func sameEvidenceRefs(evidence []event.SharedEvidence, refs []event.EvidenceRef) bool {
	if len(evidence) != len(refs) {
		return false
	}
	for i, e := range evidence {
		if e.Ref.Machine != refs[i].Machine || e.Ref.Session != refs[i].Session ||
			e.Ref.Seq != refs[i].Seq ||
			e.Ref.Digest != refs[i].Digest {
			return false
		}
	}
	return true
}

func (s *Session) sendPeers(ctx context.Context, r tool.SessionRequest) (any, error) {
	peers, err := s.resolveRecipients(ctx, r.Recipients)
	if err != nil {
		return nil, err
	}
	evidence, retry, err := s.retryEvidence(ctx, r, peers)
	if err != nil {
		return nil, err
	}
	if !retry {
		evidence, err = s.sharedEvidence(ctx, r.Evidence)
	}
	if err != nil {
		return nil, err
	}
	out := make([]tool.SessionReceipt, 0, len(peers))
	for _, peer := range peers {
		if peer.err != nil {
			out = append(
				out,
				tool.SessionReceipt{
					Recipient: peer.to,
					Status:    "rejected",
					Error:     peer.err.Error(),
				},
			)
			continue
		}
		mail := s.mailEnvelope(ctx, r, peer.peer.SessionAddress, evidence)
		if err := mail.Check(); err != nil {
			return nil, err
		}
		out = append(out, s.sendPeer(ctx, peer.peer, mail))
	}
	return tool.SessionSendReply{Receipts: out}, nil
}

func (s *Session) sendPeer(
	ctx context.Context,
	peer tool.PeerSession,
	mail event.Mail,
) tool.SessionReceipt {
	out := tool.SessionReceipt{Recipient: peer.SessionAddress, ID: mail.ID, Status: "rejected"}
	// Freeze every disclosed byte before approval; no evidence reads afterward.
	envelope, _ := json.Marshal(mail)
	if err := s.authorizePeer(ctx, "send", peer, string(envelope), false); err != nil {
		out.Error = err.Error()
		return out
	}
	reply, err := s.peerQuery(
		ctx,
		tool.SessionQuery{Action: "send", Target: peer.SessionAddress, Mail: &mail},
	)
	if err != nil {
		out.Status = "unknown"
		out.Error = err.Error()
		return out
	}
	if reply.Receipt == nil {
		out.Status = "unknown"
		out.Error = "server did not return a receipt; retry with the same key"
		return out
	}
	return *reply.Receipt
}
