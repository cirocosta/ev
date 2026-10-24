package tool

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/sdk/go/api"
)

// SessionRequest is the native tool's bounded request. Action comes from the
// selected tool, not model-supplied arguments.
type SessionRequest struct {
	Capture    uint64                 `json:"capture"`
	Action     string                 `json:"-"`
	Via        string                 `json:"via"`
	Machine    string                 `json:"machine"`
	Session    string                 `json:"session"`
	Scope      string                 `json:"scope"`
	After      uint64                 `json:"after"`
	Limit      int                    `json:"limit"`
	Section    string                 `json:"section"`
	Recipients []event.SessionAddress `json:"recipients"`
	Key        string                 `json:"key"`
	Text       string                 `json:"text"`
	Evidence   []event.EvidenceRef    `json:"evidence"`
}

type (
	// SessionQuery is the account-authenticated transport request.
	SessionQuery = api.SessionQuery
	// PeerChild is a bounded launch edge without its task body.
	PeerChild = api.PeerChild
	// PeerSession is a passive public identity/status projection.
	PeerSession = api.PeerSession
	// PublicRecord is a bounded public conversation projection.
	PublicRecord = api.PublicRecord
	// SessionReceipt distinguishes acceptance from consumption.
	SessionReceipt = api.SessionReceipt
	// SessionSendReply preserves each fan-out outcome.
	SessionSendReply = api.SessionSendReply
	// SessionReply is a finite transport page or receipt.
	SessionReply = api.SessionReply
)

// SessionTransport uses trusted discovery, never model-supplied URLs or paths.
type SessionTransport interface {
	QuerySession(context.Context, SessionQuery) (SessionReply, error)
}

// SessionTools is bound to exactly one session owner.
type SessionTools func(context.Context, SessionRequest) (any, error)

// WithSessions adds native coordination tools bound to one owner.
func (s *Set) WithSessions(run SessionTools) *Set {
	if run == nil {
		return s
	}
	set := *s
	set.tools = append([]Tool(nil), s.tools...)
	for _, t := range sessionSpecs() {
		t.Run = sessionRunner(strings.TrimPrefix(t.Spec.Name, "session_"), run)
		set.tools = append(set.tools, t)
	}
	return &set
}

func sessionRunner(
	action string,
	run SessionTools,
) func(context.Context, json.RawMessage) (Result, error) {
	return func(ctx context.Context, args json.RawMessage) (Result, error) {
		var request SessionRequest
		if err := decode(args, &request); err != nil {
			return Result{}, err
		}
		request.Action = action
		if err := request.Check(); err != nil {
			return Result{}, err
		}
		out, err := run(ctx, request)
		if err != nil {
			return Result{}, err
		}
		data, err := json.Marshal(out)
		if len(data) > maxOutput {
			return Result{}, errors.New(
				"session result exceeded its encoded bound; request a smaller page. Sends may have taken effect: retain the same key and payload on retries",
			)
		}
		return Result{Text: string(data), Failed: incompleteSend(out)}, err
	}
}

func incompleteSend(out any) bool {
	reply, ok := out.(SessionSendReply)
	if !ok {
		return false
	}
	for _, receipt := range reply.Receipts {
		if receipt.Status != "accepted" {
			return true
		}
	}
	return false
}

func sessionSpecs() []Tool {
	target := `"via":{"type":"string","maxLength":255,"description":"caller-local route returned by a previous inspection; omit for discovery by machine"},"machine":{"type":"string","maxLength":255,"description":"executing machine; omitted means here"},"session":{"type":"string","description":"full session ID"}`
	page := `"after":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":20}`
	return []Tool{
		{
			Spec: spec(
				"session_self",
				"Inspect your ev harness identity, workspace, actual native tools and lifecycle. Shared files are not isolation.",
				`{}`,
			),
			ReadKey: independentRead,
		},
		{
			Spec: spec(
				"session_list",
				"Passively discover sessions on one machine. Default scope=tree; scope=all requires explicit approval even in full-access. after is a listing offset, not an event cursor.",
				`{"machine":{"type":"string","maxLength":255},"scope":{"type":"string","enum":["tree","all"]},`+page+`}`,
			),
		},
		{
			Spec: spec(
				"session_read",
				"Passively read bounded public conversation records after a source sequence. Does not load, recover, wake or follow the target. Unrelated reads require explicit approval. Returned evidence refs pin public excerpts, not a checkout revision.",
				`{`+target+`,`+page+`}`,
				"session",
			),
		},
		{
			Spec: spec(
				"session_send",
				"Queue peer data to 1..20 explicit recipients without waking idle sessions or claiming control. Active turns consume mail at the next safe model boundary. Use the same key, recipients, text and evidence to retry; changed content conflicts. Evidence refs are verified and shared as immutable excerpts. Unrelated sends require explicit approval. accepted is durable receipt, not consumption or task completion; unknown may have arrived.",
				`{"recipients":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"object","properties":{`+target+`},"required":["session"],"additionalProperties":false}},"key":{"type":"string","minLength":1,"maxLength":100},"text":{"type":"string","maxLength":8192},"evidence":{"type":"array","maxItems":5,"items":{"type":"object","properties":{`+target+`,"seq":{"type":"integer","minimum":1},"digest":{"type":"string","minLength":64,"maxLength":64}},"required":["session","seq","digest"],"additionalProperties":false}}}`,
				"recipients",
				"key",
				"text",
			),
		},
		{
			Spec: spec(
				"session_attention",
				"Inspect a bounded, non-consuming view of your approvals/questions, inbox, background commands and child state. Does not poll shell output or wake children.",
				`{}`,
			),
			ReadKey: independentRead,
		},
		{
			Spec: spec(
				"session_context",
				"Inspect the latest captured native provider request, not an inferred current context. Sections: overview, instructions (after is byte offset), tools or messages (after is item offset). Public content is bounded; reasoning/replay bodies are unavailable. Later arrivals are not part of the captured request.",
				`{"capture":{"type":"integer","minimum":1,"description":"Pin the capture sequence returned by an earlier page; omit for latest"},"section":{"type":"string","enum":["overview","instructions","tools","messages"]},`+page+`}`,
			),
			ReadKey: independentRead,
		},
	}
}

// Check validates native requests independently of provider schema enforcement.
func (r SessionRequest) Check() error {
	if r.Limit < 0 || r.Limit > 20 || len(r.Machine) > 255 || len(r.Via) > 255 {
		return errors.New("session request exceeds page or machine bounds")
	}
	switch r.Action {
	case "self", "attention", "context":
		return nil
	case "list":
		if r.Scope != "" && r.Scope != "tree" && r.Scope != "all" {
			return errors.New("scope must be tree or all")
		}
	case "read":
		if !event.ValidID(r.Session) {
			return errors.New("session_read requires a full session ID")
		}
	case "send":
		return r.checkSend()
	default:
		return errors.New("unknown session operation")
	}
	return nil
}

func (r SessionRequest) checkSend() error {
	if len(r.Recipients) < 1 || len(r.Recipients) > 20 || len(r.Key) < 1 || len(r.Key) > 100 ||
		strings.TrimSpace(r.Text) == "" || len(r.Text) > 8192 || len(r.Evidence) > 5 {
		return errors.New(
			"send requires 1..20 recipients, key (1..100 bytes), text (1..8192 bytes), and at most five evidence refs",
		)
	}
	seen := make(map[event.SessionAddress]bool)
	for _, to := range r.Recipients {
		if !event.ValidID(to.Session) || len(to.Machine) > 255 || len(to.Via) > 255 || seen[to] {
			return errors.New("recipients must have distinct full session IDs and bounded machines")
		}
		seen[to] = true
	}
	for _, ref := range r.Evidence {
		if !event.ValidID(ref.Session) || ref.Seq == 0 || len(ref.Digest) != 64 ||
			len(ref.Machine) > 255 || len(ref.Via) > 255 {
			return fmt.Errorf("invalid evidence reference at sequence %d", ref.Seq)
		}
	}
	return nil
}
