package event

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

// Persisted observer event types.
const (
	TypeObservation       = "observation"
	TypeCompanionExchange = "companion.exchange"
	TypeCompanionBoundary = "companion.boundary"
)

// Companion is an immutable observer relationship, never a subagent parent.
type Companion struct {
	Root string `json:"root"`
}

// CompanionID gives every root one independent provider/cache identity.
func CompanionID(root string) string {
	sum := sha256.Sum256([]byte("ev companion\x00" + root))
	return hex.EncodeToString(sum[:16])
}

// Milestone links a host-owned stable identity to recorded source evidence.
type Milestone struct {
	ID     string    `json:"id"`
	Seq    uint64    `json:"seq"`
	Time   time.Time `json:"time"`
	Title  string    `json:"title"`
	Detail string    `json:"detail"`
}

// Observation atomically publishes label, milestone changes and source coverage.
type Observation struct {
	Companion  string      `json:"companion"`
	Exchange   string      `json:"exchange"`
	Base       uint64      `json:"base"`
	Through    uint64      `json:"through"`
	Label      Label       `json:"label"`
	Milestones []Milestone `json:"milestones,omitzero"`
}

// CompanionExchange preserves input, visible reply, model usage and pending publication.
type CompanionExchange struct {
	Model       string      `json:"model,omitzero"`
	Input       string      `json:"input"`
	Reply       llm.Message `json:"reply"`
	Usage       llm.Usage   `json:"usage"`
	Observation Observation `json:"observation"`
}

// CompanionBoundary resets continuation at an explicit accepted-state grounding.
type CompanionBoundary struct {
	Grounding string `json:"grounding"`
}

// ObservationSource excludes observer and operational events from eligibility.
func ObservationSource(e Event) bool {
	if e.Type == TypeMessage && e.Message != nil && e.Message.ParentCall != "" {
		return false
	}
	switch e.Type {
	case TypeInput, TypeMessage, TypeTurnStart, TypeTurnEnd, TypeApproval,
		TypeQuestion, TypeAnswer, TypeDecision, TypeDiscard:
		return true
	}
	return false
}

func companionEventAllowed(t string) bool {
	return t == TypeSession || t == TypeCompanionExchange || t == TypeCompanionBoundary ||
		t == TypeArchive ||
		t == TypeDelete ||
		t == TypeClose
}

func checkCompanion(s *Session) error {
	if s.Companion == nil {
		return nil
	}
	if !ValidID(s.Companion.Root) || s.ID != CompanionID(s.Companion.Root) {
		return errors.New("invalid companion root identity")
	}
	if s.Parent != nil || s.General || s.Workspace != nil || s.Discovery != nil ||
		s.Routine != nil ||
		s.Fork != nil ||
		s.Instructions != "" ||
		len(s.Skills) > 0 {
		return errors.New("companion cannot inherit execution capabilities")
	}
	return nil
}

func (s *State) applyObservation(e Event) error {
	o := e.Observation
	if o == nil || o.Companion != CompanionID(s.Session.ID) || s.Session.Companion != nil ||
		s.Session.Aside != nil || s.Session.Parent != nil ||
		s.Archive != nil {
		return errors.New("invalid observation owner")
	}
	data, _ := json.Marshal(o)
	if old, ok := s.observationSeen[o.Exchange]; ok {
		if old != string(data) {
			return errors.New("exchange identity reused")
		}
		return nil
	}
	if err := s.ValidateObservation(*o); err != nil {
		return err
	}
	label := o.Label
	label.Through = o.Through
	label.Timeline = s.observationTimeline(o.Milestones)
	s.Label = &label
	observation := *o
	observation.Milestones = slices.Clone(o.Milestones)
	s.Observation = &observation
	if s.observationSeen == nil {
		s.observationSeen = make(map[string]string)
	}
	s.observationSeen[o.Exchange] = string(data)
	return nil
}

// ValidateObservation checks a proposal against the current authoritative cursor.
// It does not mutate state, so inference can be validated before journal writes.
func (s *State) ValidateObservation(o Observation) error {
	if o.Companion != CompanionID(s.Session.ID) || s.Session.Companion != nil ||
		s.Session.Aside != nil || s.Session.Parent != nil ||
		s.Session.General ||
		s.Archive != nil ||
		s.Closed {
		return errors.New("invalid observation owner")
	}
	return s.checkObservation(&o)
}

func (s *State) checkObservation(o *Observation) error {
	var base uint64
	if s.Label != nil {
		base = s.Label.Through
	}
	if o.Exchange == "" || o.Base != base || o.Through <= base || o.Through > s.LastSeq {
		return errors.New("observation coverage does not extend accepted cursor")
	}
	if _, ok := s.observationSources[o.Through]; !ok {
		return errors.New("coverage must end at recorded source")
	}
	if err := CheckObservationLabel(o.Label); err != nil {
		return err
	}
	if len(o.Milestones) > 8 {
		return errors.New("too many milestone operations")
	}
	seen := map[string]bool{}
	for _, m := range o.Milestones {
		if err := s.checkMilestone(o, m, seen); err != nil {
			return err
		}
		seen[m.ID] = true
	}
	return nil
}

func (s *State) checkMilestone(o *Observation, m Milestone, seen map[string]bool) error {
	at, ok := s.observationSources[m.Seq]
	if !ok || m.Seq <= o.Base || m.Seq > o.Through || !at.Equal(m.Time) {
		return errors.New("milestone needs source evidence in covered batch")
	}
	if m.ID == "" || seen[m.ID] || strings.TrimSpace(m.Title) == "" || len(m.Title) > 160 ||
		len(m.Detail) > 1024 {
		return errors.New("invalid milestone fields")
	}
	if s.hasMilestone(m.ID) {
		return nil
	}
	for i := range o.Milestones {
		if m.ID == fmt.Sprintf("%s:%d", o.Exchange, i) {
			return nil
		}
	}
	return errors.New("new milestone identity must be host assigned")
}

// CheckObservationLabel bounds generated content and rejects model-owned projection fields.
func CheckObservationLabel(l Label) error {
	if strings.TrimSpace(l.Title) == "" || len(l.Title) > 160 || len(l.Description) > 1024 ||
		len(l.Summary) > 4096 || len(l.Briefing) > 1024 ||
		len(l.Next) > 1024 ||
		l.Through != 0 ||
		len(l.Timeline) > 0 {
		return errors.New("invalid observation label fields")
	}
	switch l.State {
	case LabelWorking, LabelWaiting, LabelDone, LabelBlocked:
		return nil
	}
	return errors.New("invalid observation label state")
}

func (s *State) applyCompanionExchange(e Event) error {
	x := e.CompanionExchange
	if s.Session.Companion == nil || x == nil || x.Observation.Companion != s.Session.ID ||
		len(x.Input) == 0 ||
		len(x.Input) > 32768 ||
		len(x.Reply.Text) > 16384 {
		return errors.New("invalid companion exchange")
	}
	if x.Reply.Role != llm.Assistant || len(x.Reply.ToolCalls) > 0 || x.Reply.ToolCallID != "" ||
		len(x.Reply.Attachments) > 0 ||
		x.Reply.Replay != nil {
		return errors.New("companion reply cannot carry capabilities")
	}
	if s.companionSeen[x.Observation.Exchange] {
		return errors.New("duplicate companion exchange")
	}
	if s.companionSeen == nil {
		s.companionSeen = make(map[string]bool)
	}
	s.companionSeen[x.Observation.Exchange] = true
	exchange := *x
	exchange.Observation.Milestones = slices.Clone(x.Observation.Milestones)
	s.CompanionExchanges = append(s.CompanionExchanges, exchange)
	return nil
}

func (s *State) applyCompanionBoundary(e Event) error {
	if s.Session.Companion == nil || e.CompanionBoundary == nil ||
		len(e.CompanionBoundary.Grounding) > 16384 {
		return errors.New("invalid companion boundary")
	}
	s.CompanionContext = len(s.CompanionExchanges)
	s.CompanionGrounding = e.CompanionBoundary.Grounding
	return nil
}

func (s *State) hasMilestone(id string) bool {
	if s.Label == nil {
		return false
	}
	return slices.ContainsFunc(s.Label.Timeline, func(m Milestone) bool { return m.ID == id })
}

func (s *State) observationTimeline(operations []Milestone) []Milestone {
	var timeline []Milestone
	if s.Label != nil {
		timeline = slices.Clone(s.Label.Timeline)
	}
	for _, m := range operations {
		i := slices.IndexFunc(timeline, func(old Milestone) bool { return old.ID == m.ID })
		if i < 0 {
			timeline = append(timeline, m)
		} else {
			timeline[i] = m
		}
	}
	return timeline
}

func (s *State) rememberObservationSource(e Event) {
	if ObservationSource(e) {
		s.sourceSeq = e.Seq
	} else if e.Type != TypeMessage || e.Message == nil || e.Message.ParentCall == "" {
		return
	}
	// retain legacy audit receipt boundaries for replay and pending publication,
	// but never make audit-only activity eligible for new inference.
	if s.observationSources == nil {
		s.observationSources = make(map[uint64]time.Time)
	}
	s.observationSources[e.Seq] = e.Time
}
