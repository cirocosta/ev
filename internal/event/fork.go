package event

import (
	"encoding/json"
	"fmt"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

// Fork records the immutable source boundary of an independent conversation.
type Fork struct {
	Session string `json:"session"`
	Seq     uint64 `json:"seq"`
}

// ForkEvents copies an exact inclusive message prefix and makes it idle.
// No payload in the returned log aliases the source.
func ForkEvents(source []Event, target string, seq uint64) ([]Event, error) {
	if !ValidID(target) || seq == 0 || seq > uint64(len(source)) {
		return nil, fmt.Errorf("invalid fork boundary or target")
	}
	prefix := source[:seq]
	if prefix[len(prefix)-1].Seq != seq || prefix[len(prefix)-1].Type != TypeMessage {
		return nil, fmt.Errorf("fork boundary must name a recorded message")
	}
	data, err := json.Marshal(prefix)
	if err != nil {
		return nil, err
	}
	var copied []Event
	if err = json.Unmarshal(data, &copied); err != nil {
		return nil, err
	}
	if err := forkHeader(copied, target, seq); err != nil {
		return nil, err
	}
	builder := forkBuilder{}
	if err := builder.retain(copied); err != nil {
		return nil, err
	}
	if err := builder.finish(prefix[len(prefix)-1].Time); err != nil {
		return nil, err
	}
	return builder.events, nil
}

func forkHeader(copied []Event, target string, seq uint64) error {
	var original State
	for _, e := range copied {
		if err := original.Apply(e); err != nil {
			return err
		}
	}
	header := *copied[0].Session
	header.ID = target
	header.Fork = &Fork{Session: original.Session.ID, Seq: seq}
	header.Parent = nil
	header.Routine = nil
	header.Workspace = nil
	header.Instructions = original.Session.Instructions
	header.Skills = original.Session.Skills
	if w := original.Session.Workspace; w != nil {
		header.Discovery = &DiscoveryContext{
			Owner:      original.Session.ID,
			Root:       w.Path,
			Repository: w.Repository,
		}
	}
	copied[0].Session = &header
	return nil
}

type forkBuilder struct {
	state  State
	events []Event
}

func (b *forkBuilder) append(e Event) error {
	e.Seq = uint64(len(b.events) + 1)
	if err := b.state.Apply(e); err != nil {
		return err
	}
	b.events = append(b.events, e)
	return nil
}

func retainForkEvent(e Event, removed map[string]bool) bool {
	switch e.Type {
	case TypeGoal,
		TypeVoice,
		TypeDelegation,
		TypeWorkspaceBase,
		TypeWorkspaceReady,
		TypeWorkspaceError,
		TypeClose,
		TypeDelete:
		return false
	case TypeApproval:
		if e.Approval.Delegation != "" {
			removed[e.Approval.ID] = true
			return false
		}
	case TypeDecision:
		return !removed[e.Decision.Approval]
	}
	return true
}

func (b *forkBuilder) finish(at time.Time) error {
	for _, call := range b.state.OpenCalls() {
		if err := b.append(
			Event{
				Time: at,
				Type: TypeMessage,
				Message: &Message{
					Message: llm.Message{
						Role:       llm.Tool,
						ToolCallID: call.ID,
						Text:       "Historical call interrupted at fork; its outcome is unknown. Source side effects are not owned by this session.",
					},
					Failed: true,
				},
			},
		); err != nil {
			return err
		}
	}
	if b.state.Turn != "" {
		if err := b.append(
			Event{
				Time:    at,
				Type:    TypeTurnEnd,
				TurnEnd: &TurnEnd{ID: b.state.Turn, Status: Interrupted},
			},
		); err != nil {
			return err
		}
	}
	return b.discard(at)
}

func (b *forkBuilder) discard(at time.Time) error {
	for _, input := range b.state.Queue() {
		if err := b.append(
			Event{
				Time:    at,
				Type:    TypeDiscard,
				Discard: &Discard{Input: input.ID, Reason: "discarded at fork"},
			},
		); err != nil {
			return err
		}
	}
	return nil
}

func (b *forkBuilder) retain(copied []Event) error {
	removed := map[string]bool{}
	for _, e := range copied {
		if !retainForkEvent(e, removed) {
			continue
		}
		if e.Message != nil {
			e.Message.Delegation = ""
		}
		if err := b.append(e); err != nil {
			return err
		}
	}
	return nil
}
