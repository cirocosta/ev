package event

import (
	"cmp"
	"encoding/json"
	"fmt"
	"time"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

// Fork records the immutable source boundary of an independent conversation.
type Fork struct {
	Session string `json:"session"`
	Seq     uint64 `json:"seq"`
}

// ForkEvents copies an exact inclusive message prefix and makes it idle.
// No payload in the returned log aliases the source.
func ForkEvents(source []Event, target string, seq uint64) ([]Event, error) {
	if !ValidID(target) {
		return nil, fmt.Errorf("invalid fork target %q", target)
	}
	copied, err := forkPrefix(source, seq)
	if err != nil {
		return nil, err
	}
	copied, original, err := forkDefinitions(copied)
	if err != nil {
		return nil, err
	}
	header := *copied[0].Session
	header.InstructionSources = original.Session.InstructionSources
	header.Instructions, header.Skills = original.Session.Instructions, original.Session.Skills
	builder := forkBuilder{source: header.ID, target: target}
	copied[0].Session = forkHeader(header, target, seq)
	if err := builder.retain(copied); err != nil {
		return nil, err
	}
	// the open turn ends when its last message was recorded, so that its
	// time worked stays true.
	if err := builder.finish(copied[len(copied)-1].Time); err != nil {
		return nil, err
	}
	return builder.events, nil
}

// forkDefinitions retains body revisions without inheriting request provenance.
func forkDefinitions(copied []Event) ([]Event, State, error) {
	// a managed source learns its instructions and skills after its header.
	var original State
	retained := copied[:0]
	for _, e := range copied {
		if err := original.Apply(e); err != nil {
			return nil, State{}, err
		}
		if e.Prompt != nil {
			// Request-only captures add no history after native provenance is stripped.
			if e.Prompt.BodyRef != 0 {
				continue
			}
			prompt := *original.Prompt
			prompt.BodyRef, prompt.Native = 0, nil
			e.Prompt = &prompt
		}
		retained = append(retained, e)
	}
	copied = retained
	return copied, original, nil
}

// forkPrefix deep-copies the events through the message at seq.
func forkPrefix(source []Event, seq uint64) ([]Event, error) {
	if seq == 0 || seq > uint64(len(source)) ||
		source[seq-1].Seq != seq || source[seq-1].Type != TypeMessage {
		return nil, fmt.Errorf("pick a recorded message of this session to fork from")
	}
	data, err := json.Marshal(source[:seq])
	if err != nil {
		return nil, err
	}
	var copied []Event
	err = json.Unmarshal(data, &copied)
	return copied, err
}

// forkHeader names the fork and its source; a managed source's workspace
// stays the source's, so the fork only discovers in it.
func forkHeader(header Session, target string, seq uint64) *Session {
	source := header.ID
	header.CacheKey = cmp.Or(header.CacheKey, source)
	header.ID = target
	header.Fork = &Fork{Session: source, Seq: seq}
	header.Aside = nil
	header.Parent = nil
	header.Routine = nil
	if w := header.Workspace; w != nil {
		header.Discovery = &DiscoveryContext{
			Owner:      source,
			Root:       w.Path,
			Repository: w.Repository,
		}
	}
	header.Workspace = nil
	return &header
}

type forkBuilder struct {
	source, target string
	state          State
	events         []Event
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
	case TypeAsideClose,
		TypeMail,
		TypeBugReport,
		TypeObservation,
		TypeCompanionExchange,
		TypeCompanionBoundary,
		TypePlanning,
		TypeGoal,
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
	refs := map[uint64]uint64{}
	for _, e := range copied {
		if !retainForkEvent(e, removed) {
			continue
		}
		refs[e.Seq] = uint64(len(b.events) + 1)
		if r := e.DiagramRepair; r != nil {
			r.MessageSeq = refs[r.MessageSeq]
			r.ReplacementSeq = refs[r.ReplacementSeq]
		}
		b.adopt(e)
		if err := b.append(e); err != nil {
			return err
		}
	}
	return nil
}

// adopt moves the source's session facts to the fork, which owns its copy.
func (b *forkBuilder) adopt(e Event) {
	if e.Memory != nil {
		b.adoptFact(&e.Memory.Fact)
	}
	if e.Message == nil || e.Message.Facts == nil || e.Message.Facts.Memory == nil {
		return
	}
	for i := range e.Message.Facts.Memory.Facts {
		b.adoptFact(&e.Message.Facts.Memory.Facts[i])
	}
}

func (b *forkBuilder) adoptFact(f *Fact) {
	if f.Level == LevelSession && f.Scope == b.source {
		f.Scope = b.target
	}
}
