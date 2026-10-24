package event

import (
	"cmp"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"
	"unicode"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

const titleRunes = 80

// State is the fold of a session log. Its zero value is ready for the
// first event.
type State struct {
	Inbox              []MailState
	PromptSeq          uint64
	Prompt             *Prompt
	BugReports         []BugReport
	AsideClosing       bool
	Review             *ArchiveReview
	diagramPending     *DiagramRepair
	diagramTarget      *DiagramRepair
	diagramIndex       int
	diagramRequestSeq  uint64
	diagramLatest      uint64
	diagramAssistants  map[uint64]int
	diagramAttempts    int
	Label              *Label
	Observation        *Observation
	CompanionExchanges []CompanionExchange
	CompanionContext   int
	CompanionGrounding string
	observationSources map[uint64]time.Time
	observationSeen    map[string]string
	companionSeen      map[string]bool
	Archive            *Archive
	Delete             *DeleteIntent
	Session            Session
	// Created is the time of the immutable session event.
	Created     time.Time
	Workspace   *WorkspaceState
	Delegations []DelegationState
	// Title is the start of the first input; Meta.Title, when set, wins.
	Title string
	// Meta is the title and description people set.
	Meta     Meta
	Messages []Message
	Compact  Compact
	// Turn is the open turn, empty when the session is idle.
	Turn string
	// Paused is the failed compaction turn awaiting human input.
	Paused string
	// Approval waits for a decision, nil when none does.
	Approval *Approval
	// Question waits for an answer, nil when none does.
	Question *Question
	Closed   bool
	// Plan is what the last successful plan call wrote, nil before one.
	Plan *Plan
	// Goal is the session's goal, nil before one is set.
	Goal     *GoalState
	Planning *PlanningState `json:"planning,omitzero"`
	// TurnStart is when the open turn, or else the last one, started.
	TurnStart time.Time
	// Ended is how the last finished turn ended, nil before one ends, and
	// EndTime is when.
	Ended   *TurnEnd
	EndTime time.Time
	LastSeq uint64

	queue []Input
	seen  map[string]bool
	// turnMessages bounds unresolved calls to the current turn.
	turnMessages int
	// touched holds the files a tool changed, so that only the first
	// change of a file keeps its first version.
	touched map[string]bool
	// memory holds the session's own facts by id, tombstones included,
	// and memoryOrder their ids in the order they were added.
	memory      map[string]Fact
	memoryOrder []string
	voice       voiceFold
	// sourceSeq and updated are derived listing cursors from accepted events.
	sourceSeq uint64
	updated   time.Time
}

var appliers = map[string]func(*State, Event) error{
	TypeMail:              (*State).applyMail,
	TypePrompt:            (*State).applyPrompt,
	TypeBugReport:         (*State).applyBugReport,
	TypeAsideClose:        (*State).applyAsideClose,
	TypeArchiveReview:     (*State).applyArchiveReview,
	TypeDiagramRepair:     (*State).applyDiagramRepair,
	TypeObservation:       (*State).applyObservation,
	TypeCompanionExchange: (*State).applyCompanionExchange,
	TypeCompanionBoundary: (*State).applyCompanionBoundary,
	TypeArchive:           (*State).applyArchive,
	TypeDelete:            (*State).applyDelete,
	TypeFileEdit:          (*State).applyFileEdit,
	TypeSession:           (*State).applySession,
	TypeWorkspaceBase:     (*State).applyWorkspaceBase,
	TypeWorkspaceReady:    (*State).applyWorkspaceReady,
	TypeWorkspaceError:    (*State).applyWorkspaceError,
	TypeDelegation:        (*State).applyDelegation,
	TypeGoal:              (*State).applyGoal,
	TypePlanning:          (*State).applyPlanning,
	TypeInput:             (*State).applyInput,
	TypeDiscard:           (*State).applyDiscard,
	TypeTurnStart:         (*State).applyTurnStart,
	TypeMessage:           (*State).applyMessage,
	TypeApproval:          (*State).applyApproval,
	TypeDecision:          (*State).applyDecision,
	TypeQuestion:          (*State).applyQuestion,
	TypeAnswer:            (*State).applyAnswer,
	TypeTurnEnd:           (*State).applyTurnEnd,
	TypeCompact:           (*State).applyCompact,
	TypeCompactAttempt:    (*State).applyCompactAttempt,
	TypeClose:             (*State).applyClose,
	TypeSettings:          (*State).applySettings,
	TypeMeta:              (*State).applyMeta,
	TypeMemory:            (*State).applyMemory,
	TypeVoice:             (*State).applyVoice,
}

// Apply folds the next persisted event into the state. Events must arrive
// in sequence; an inconsistent event leaves the state unchanged.
func (s *State) Apply(e Event) error {
	if e.Seq != s.LastSeq+1 {
		return fmt.Errorf("event %d after %d", e.Seq, s.LastSeq)
	}
	if (e.Type == TypeSession) != (s.LastSeq == 0) {
		return fmt.Errorf("a log starts with exactly one session event, got %s", e.Type)
	}
	if err := s.checkAsideEvent(e); err != nil {
		return err
	}
	if err := s.checkEventRole(e); err != nil {
		return err
	}
	// a newer server's event type carries nothing this fold knows: the log
	// still reads, so a new event needs no API bump.
	if apply, ok := appliers[e.Type]; ok {
		if err := apply(s, e); err != nil {
			return fmt.Errorf("event %d (%s): %w", e.Seq, e.Type, err)
		}
	}
	s.rememberObservationSource(e)
	if e.Type != TypeMeta && e.Type != TypeObservation && e.Type != TypeBugReport {
		s.updated = e.Time
	}
	s.LastSeq = e.Seq
	return nil
}

// SourceSeq is the sequence of the latest accepted observation source event.
func (s *State) SourceSeq() uint64 { return s.sourceSeq }

// Updated is the time of the latest accepted event other than metadata or
// observation.
func (s *State) Updated() time.Time { return s.updated }

// Known reports whether this fold understands events of type t.
func Known(t string) bool {
	_, ok := appliers[t]
	return ok
}

// Queue returns the input that is accepted but not yet delivered.
func (s *State) Queue() []Input {
	return slices.Clone(s.queue)
}

// PendingSteer reports pending human steering without copying the input queue.
func (s *State) PendingSteer() bool {
	for _, input := range s.queue {
		if input.Mode == Steer {
			return true
		}
	}
	return false
}

// Seen reports whether an input with this id was accepted.
func (s *State) Seen(id string) bool {
	return s.seen[id]
}

// Conversation projects a compatible checkpoint and its suffix, or the full
// original history when a native checkpoint belongs to another provider/model.
func (s *State) Conversation() []llm.Message {
	return s.ConversationFor(s.Session.Settings.Provider, s.Session.Settings.Model)
}

// ConversationFor projects history for a runtime's captured provider and model.
// Settings changes affect the next turn, not the runtime that is still running.
func (s *State) ConversationFor(provider, model string) []llm.Message {
	start := s.Compact.Start
	replay := s.Compact.Replay
	if replay != nil &&
		(cmp.Or(provider, "codex") != replay.Provider || model != replay.Model) {
		start, replay = 0, nil
	}
	messages := make([]llm.Message, 0, len(s.Messages)-start+1)
	if replay != nil {
		messages = append(messages, llm.Message{Role: llm.Assistant, Replay: replay})
	}
	if s.Compact.Summary != "" {
		messages = append(messages, llm.Message{
			Role: llm.Assistant,
			Text: "Summary of the earlier conversation:\n" + s.Compact.Summary,
		})
	}
	for _, m := range s.Messages[start:] {
		messages = append(messages, m.Message)
	}
	return messages
}

// OpenCalls returns unresolved tool calls in the current turn. A runtime
// may interleave assistant messages and steering before a call finishes.
func (s *State) OpenCalls() []llm.ToolCall {
	answered := make(map[string]bool)
	for _, m := range s.Messages[s.turnMessages:] {
		if m.Role == llm.Tool {
			answered[m.ToolCallID] = true
		}
	}
	var calls []llm.ToolCall
	for _, m := range s.Messages[s.turnMessages:] {
		for _, c := range m.ToolCalls {
			if !answered[c.ID] {
				calls = append(calls, c)
			}
		}
	}
	return calls
}

func (s *State) applySettings(e Event) error {
	c := e.Settings
	if c == nil || *c == (Change{}) {
		return errors.New("missing settings")
	}
	if c.Provider != "" {
		s.Session.Settings.Provider = c.Provider
	}
	if c.Model != "" {
		s.Session.Settings.Model = c.Model
	}
	if c.Effort != "" {
		s.Session.Settings.Effort = c.Effort
	}
	return nil
}

func (s *State) applyMeta(e Event) error {
	c := e.Meta
	if c == nil || c.Title == nil && c.Description == nil {
		return errors.New("missing meta")
	}
	s.Meta.Edit(*c, e.Time)
	return nil
}

// Edit applies a person's change made at a time.
func (m *Meta) Edit(c MetaChange, at time.Time) {
	m.Title = edit(m.Title, c.Title, c.Client, at)
	m.Description = edit(m.Description, c.Description, c.Client, at)
}

// edit applies one field of a meta change: nil keeps the old value, and
// empty text clears it.
func edit(old *Edited, text *string, client string, at time.Time) *Edited {
	switch {
	case text == nil:
		return old
	case *text == "":
		return nil
	}
	return &Edited{Text: *text, Client: client, Time: at}
}

func (s *State) applySession(e Event) error {
	if err := checkSession(e.Session); err != nil {
		return err
	}
	if e.Session.Workspace != nil {
		s.Workspace = &WorkspaceState{}
	}

	s.Session = *e.Session
	if e.Session.Companion != nil {
		relation := *e.Session.Companion
		s.Session.Companion = &relation
	}
	s.Created = e.Time
	if e.Session.Discovery != nil {
		discovery := *e.Session.Discovery
		s.Session.Discovery = &discovery
	}
	if e.Session.Workspace != nil {
		intent := *e.Session.Workspace
		s.Session.Workspace = &intent
	}
	s.seen = make(map[string]bool)
	return nil
}

func (s *State) applyInput(e Event) error {
	input := e.Input
	switch {
	case input == nil || input.ID == "":
		return fmt.Errorf("missing input")
	case s.seen[input.ID]:
		return fmt.Errorf("duplicate input %s", input.ID)
	case input.Mode != Steer && input.Mode != Queue:
		return fmt.Errorf("unknown input mode %q", input.Mode)
	}
	s.Paused = ""
	s.seen[input.ID] = true
	s.queue = append(s.queue, *input)
	for i := range s.Delegations {
		s.Delegations[i].Paused = false
	}
	if s.Title == "" && input.Voice != nil {
		s.Title = Title(input.Voice.Human)
	}
	if s.Title == "" {
		s.Title = Title(input.Text)
	}
	return nil
}

func (s *State) applyDiscard(e Event) error {
	if e.Discard == nil || !s.dequeue(e.Discard.Input) {
		return fmt.Errorf("discard of an input that is not queued")
	}
	return nil
}

func (s *State) applyTurnStart(e Event) error {
	if s.Paused != "" {
		return errors.New("compaction recovery awaits new human input")
	}
	if e.TurnStart == nil || s.Turn != "" {
		return fmt.Errorf("turn start while a turn is open")
	}
	s.diagramPending, s.diagramAttempts = nil, 0
	s.diagramTarget = nil
	clear(s.diagramAssistants)
	s.diagramLatest = 0
	s.Turn, s.TurnStart = e.TurnStart.ID, e.Time
	s.turnMessages = len(s.Messages)
	return nil
}

func (s *State) applyMessage(e Event) error {
	m := e.Message
	switch {
	case m == nil:
		return fmt.Errorf("missing message")
	case s.Turn == "":
		return fmt.Errorf("message outside a turn")
	case m.Mail != "" && !s.validMailMessage(m):
		return fmt.Errorf("invalid peer message delivery")
	case m.Delegation != "" && !s.validDelegationMessage(m):
		return fmt.Errorf("invalid delegation delivery")
	case m.Input != "" && !s.dequeue(m.Input):
		return fmt.Errorf("message delivers input %s that is not queued", m.Input)
	}
	s.markDeliveries(m)
	if m.Role == llm.Assistant {
		if s.diagramAssistants == nil {
			s.diagramAssistants = make(map[uint64]int)
		}
		// hash only on repair feedback, not for every ordinary model response.
		s.diagramAssistants[e.Seq] = len(s.Messages)
		s.diagramLatest = e.Seq
	}
	s.Messages = append(s.Messages, *m)
	if m.Voice {
		s.voice.pending = ""
	}
	s.rememberCall(m)
	s.rememberToolFacts(m)
	return nil
}

func (s *State) markDeliveries(m *Message) {
	if mail := s.MailByID(m.Mail); mail != nil {
		mail.Delivered = true
	}
	// a fork's copied results name children it does not own.
	if d := s.Delegation(m.Delegation); d != nil {
		d.Delivered = true
	}
}

func (s *State) rememberToolFacts(m *Message) {
	if m.Role != llm.Tool || m.Facts == nil {
		return
	}
	if !m.Failed && m.Facts.Plan != nil {
		s.Plan = m.Facts.Plan
	}
	if m.Facts.Edit == nil {
		return
	}
	if s.touched == nil {
		s.touched = make(map[string]bool)
	}
	s.touched[m.Facts.Edit.Path] = true
}

// Touched reports whether a tool of the session changed the file at path.
func (s *State) Touched(path string) bool {
	return s.touched[path]
}

func (s *State) applyApproval(e Event) error {
	if e.Approval == nil || (s.Turn == "" && e.Approval.Delegation == "") || s.Approval != nil {
		return fmt.Errorf("approval outside a turn or while another waits")
	}
	approval := *e.Approval
	s.Approval = &approval
	return nil
}

func (s *State) applyDecision(e Event) error {
	if e.Decision == nil || s.Approval == nil || s.Approval.ID != e.Decision.Approval {
		return fmt.Errorf("decision for an approval that does not wait")
	}
	s.Approval = nil
	return nil
}

func (s *State) applyQuestion(e Event) error {
	if e.Question == nil || s.Turn == "" || s.Question != nil {
		return fmt.Errorf("question outside a turn or while another waits")
	}
	question := *e.Question
	s.Question = &question
	return nil
}

func (s *State) applyAnswer(e Event) error {
	if e.Answer == nil || s.Question == nil || s.Question.ID != e.Answer.Question {
		return fmt.Errorf("answer for a question that does not wait")
	}
	if n := len(e.Answer.Answers); n != 0 && n != len(s.Question.Questions) {
		return fmt.Errorf("%d replies for %d questions", n, len(s.Question.Questions))
	}
	s.Question = nil
	return nil
}

func (s *State) applyTurnEnd(e Event) error {
	if e.TurnEnd == nil || s.Turn == "" || s.Turn != e.TurnEnd.ID {
		return fmt.Errorf("end of a turn that is not open")
	}
	s.closeDiagramRepair("interrupted at turn end")
	s.Turn, s.Question = "", nil
	if s.Approval != nil && s.Approval.Delegation == "" {
		s.Approval = nil
	}
	end := *e.TurnEnd
	s.Ended, s.EndTime = &end, e.Time
	if end.Reason == ReasonCompaction {
		s.Paused = end.ID
	}
	return nil
}

func (s *State) applyCompact(e Event) error {
	if e.Compact == nil || e.Compact.Start < 0 || e.Compact.Start > len(s.Messages) {
		return fmt.Errorf("compaction outside the conversation")
	}
	if e.Compact.Replay != nil {
		if e.Compact.Summary != "" {
			return errors.New("compaction cannot contain both summary and replay")
		}
		if err := checkCompactReplay(e.Compact.Replay); err != nil {
			return err
		}
	}
	// reexpanding a native checkpoint can produce an earlier retained boundary.
	s.Compact = *e.Compact
	return nil
}

func checkCompactReplay(replay *llm.Replay) error {
	if replay.Provider != "codex" || strings.TrimSpace(replay.Model) == "" ||
		len(replay.Items) != 1 {
		return errors.New("compaction replay needs a Codex model and one encrypted checkpoint")
	}
	var item struct {
		Type      string `json:"type"`
		Encrypted string `json:"encrypted_content"`
	}
	if err := json.Unmarshal(replay.Items[0], &item); err != nil {
		return fmt.Errorf("invalid compaction replay: %w", err)
	}
	if (item.Type != "compaction" && item.Type != "compaction_summary") ||
		strings.TrimSpace(item.Encrypted) == "" {
		return errors.New("compaction replay needs a nonempty encrypted compaction item")
	}
	return nil
}

func (s *State) applyClose(Event) error {
	s.Closed = true
	return nil
}

func (s *State) dequeue(id string) bool {
	index := slices.IndexFunc(s.queue, func(input Input) bool { return input.ID == id })
	if index < 0 {
		return false
	}
	s.queue = slices.Delete(s.queue, index, index+1)
	return true
}

// Title returns a one-line title of at most 80 characters for text.
func Title(text string) string {
	var title [titleRunes]rune
	n, space := 0, false
	for _, r := range text {
		if unicode.IsSpace(r) {
			space = n > 0
			continue
		}
		if space {
			title[n] = ' '
			n++
			space = false
		}
		if n == len(title) {
			break
		}
		title[n] = r
		n++
		if n == len(title) {
			break
		}
	}
	return string(title[:n])
}

func checkSession(info *Session) error {
	if info == nil || info.ID == "" {
		return fmt.Errorf("missing session")
	}
	if err := checkAsideHeader(info); err != nil {
		return err
	}

	if info.General && (info.Parent != nil || info.Workspace != nil || info.Discovery != nil) {
		return errors.New("general session cannot include a parent or managed workspace")
	}
	if err := checkSessionRelations(info); err != nil {
		return err
	}
	return checkSessionBinding(info)
}

func (s *State) validDelegationMessage(m *Message) bool {
	d := s.Delegation(m.Delegation)
	if d == nil && s.Session.Fork != nil {
		// a fork keeps results its source delivered, not the children.
		return m.Role == llm.User && m.Input == ""
	}
	return d != nil && d.Terminal() && !d.Delivered && m.Role == llm.User && m.Input == "" &&
		m.Text == DelegationText(*d)
}

// DelegationText attributes child data explicitly in model context.
func DelegationText(d DelegationState) string {
	machine := cmp.Or(d.Machine, "this machine")
	return fmt.Sprintf("Subagent %s on %s (%s):\n%s", d.Child, machine, d.Status, d.Text)
}

func (s *State) checkAsideEvent(e Event) error {
	if s.AsideClosing &&
		(e.Type == TypeInput || e.Type == TypeSettings || e.Type == TypeGoal || e.Type == TypeTurnStart) {
		return errors.New("aside is closing")
	}
	if s.Session.Aside != nil {
		switch e.Type {
		case TypeObservation, TypeCompanionExchange, TypeCompanionBoundary,
			TypeGoal, TypeDelegation, TypeVoice, TypePlanning:
			return errors.New("asides cannot run automation or tools")
		}
	}
	return nil
}

func checkAsideHeader(info *Session) error {
	if info.Aside != nil &&
		(info.Companion != nil || info.Cwd != "" || info.Discovery != nil || info.Workspace != nil || info.Parent != nil || info.General || info.Routine != nil || len(info.Skills) != 0 || info.Aside.Policy == "" || info.Aside.RequestHash == "" || info.Fork == nil) {
		return errors.New(
			"aside requires fixed policy and provenance without executable workspace or automation",
		)
	}
	return nil
}

func checkSessionBinding(info *Session) error {
	if info.Discovery != nil && info.Workspace != nil {
		return errors.New("managed intent cannot include inherited discovery")
	}
	if info.Discovery != nil {
		return info.Discovery.check(info.Cwd)
	}
	if info.Workspace != nil {
		return info.Workspace.check(info)
	}
	return nil
}

func (s *State) checkEventRole(e Event) error {
	if s.Workspace != nil && !s.Workspace.Ready &&
		(e.Type == TypeInput || e.Type == TypeTurnStart) {
		return errors.New(
			"workspace provisioning incomplete; retry creation before submitting input",
		)
	}
	if s.Session.Companion != nil && !companionEventAllowed(e.Type) {
		return errors.New("companion sessions cannot execute ordinary work")
	}
	if s.Delete != nil {
		return errors.New("session deletion is in progress")
	}
	return nil
}

func checkSessionRelations(info *Session) error {
	if err := checkCompanion(info); err != nil {
		return err
	}
	return info.Parent.Check()
}
