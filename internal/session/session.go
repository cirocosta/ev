// Package session runs sessions: each one is an append-only event log plus
// the turns that extend it. Clients subscribe to the log; replay and live
// delivery use the same events.
package session

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/browser"
	"github.com/cirocosta/ev/internal/computer"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/tool"
	"github.com/cirocosta/ev/sdk/go/api"
)

// subscriberBuffer is how many events a slow subscriber may fall behind
// before it is dropped and has to reconnect.
const subscriberBuffer = 1024

var (
	// ErrNotController rejects an action from a client that does not
	// control the session.
	ErrNotController = errors.New("another client controls this session")
	// ErrClosed rejects an action on a closed session.
	ErrClosed = errors.New("the session is closed")
	// ErrNotFound reports an unknown session.
	ErrNotFound = errors.New("no such session")
	// ErrCursor rejects a subscription after an event the log does not
	// have, for example because the server lost events in a crash.
	ErrCursor = errors.New("the session log is shorter than the client's; attach again")
)

// Session is one live session. Its methods are safe for concurrent use.
type Session struct {
	// computer owns transient window handles, never conversation state.
	computer computer.Computer
	// browser owns transient processes, never conversation state.
	browser browser.Browser
	deps    *Deps
	journal *journal
	shells  *shell.Manager
	// env is the environment the session was created with; its tool calls
	// and the children it starts use it.
	env   []string
	tools *tool.Set
	// project is the project key of the session's directory, read once.
	project      string
	turns        sync.WaitGroup
	sides        sync.WaitGroup
	followers    sync.WaitGroup
	followCtx    context.Context
	followCancel context.CancelFunc
	changed      chan struct{}
	saves        sync.WaitGroup
	// saving holds turns back while a human save of this session runs;
	// the save starts them when it ends.
	saving bool
	// approving holds a token while an approval waits, so that approvals
	// wait one at a time and a canceled one stops waiting for its turn. It
	// is taken before mu.
	approving chan struct{}
	// asking holds a token while a question waits, as approving does.
	asking chan struct{}
	// blobs holds the session's attachments; it has its own lock.
	blobs *blobs

	mu         sync.Mutex
	state      event.State
	events     []event.Event
	subs       map[*Subscription]struct{}
	controller string
	activity   string
	compaction *event.CompactionProgress
	// partial is the text the current model call streamed; clients were
	// sent its first sent bytes, and flushing is set while a send waits.
	partial    strings.Builder
	sent       int
	flushing   bool
	cancel     context.CancelFunc
	cancelSide context.CancelFunc
	decision   chan bool
	answer     chan []event.Reply
	closeDone  chan struct{}
	closeErr   error
	closing    bool
	broken     error
	recovery   *journalRecovery
	// tracker holds the spans of the first tracked events, for activity.
	tracker *tracker
	tracked int
	// auditing is set while Jev judges a goal's turn, which cancelAudit
	// stops.
	auditing    bool
	cancelAudit context.CancelFunc
}

// Info summarizes a session for listings.
type Info struct {
	Aside  *event.Aside         `json:"aside,omitzero"`
	Review *event.ArchiveReview `json:"review,omitzero"`
	// SourceSeq is derived progress for scheduling, never a client-owned cursor.
	SourceSeq    uint64         `json:"-"`
	Archive      *event.Archive `json:"archive,omitzero"`
	General      bool           `json:"general,omitzero"`
	AsideClosing bool           `json:"aside_closing,omitzero"`
	Fork         *event.Fork    `json:"fork,omitzero"`
	// Workspace is the immutable managed intent; Provisioning is folded progress.
	Discovery    *event.DiscoveryContext `json:"discovery,omitzero"`
	Workspace    *event.WorkspaceIntent  `json:"workspace,omitzero"`
	Provisioning *event.WorkspaceState   `json:"provisioning,omitzero"`
	ID           string                  `json:"id"`
	Cwd          string                  `json:"cwd"`
	// Title is the title a person set, else the start of the first input;
	// a client that shows labels prefers Meta, then Label, then Title.
	Title  string `json:"title"`
	Status string `json:"status"`
	// Created is the immutable session event's time.
	Created time.Time `json:"created,omitzero"`
	// Updated is the time of the last event, edits of Meta aside.
	Updated    time.Time `json:"updated"`
	Controller string    `json:"controller,omitzero"`
	// Meta is the title and description people set, nil when neither is.
	Meta *event.Meta `json:"meta,omitzero"`
	// Shells counts running background commands.
	Shells int `json:"shells,omitzero"`
	// Parent links a subagent's session to the session that started it.
	Parent *event.Parent `json:"parent,omitzero"`
	// Repo names the origin remote of the checkout at Cwd, such as
	// github.com/cirocosta/ev; the server fills it when listing.
	Repo string `json:"repo,omitzero"`
	// Label is what the label routine last wrote of the session; the
	// server fills it when listing.
	Label *event.Label `json:"label,omitzero"`
	// Plan is the progress of the session's latest plan, nil before one.
	Plan *PlanProgress `json:"plan,omitzero"`
	// Model and Effort are the settings of the next turn.
	Model  string `json:"model,omitzero"`
	Effort string `json:"effort,omitzero"`
	// Turn is the running turn's id, which an interrupt names; Activity
	// says what it does, and Started when it started.
	Turn     string    `json:"turn,omitzero"`
	Activity string    `json:"activity,omitzero"`
	Started  time.Time `json:"started,omitzero"`
	// Ended is how the last finished turn ended, nil before one ends.
	Ended *Ended `json:"ended,omitzero"`
	// Approval and Question wait for the reader, so that a listing can
	// show and answer them.
	Approval *PendingApproval `json:"approval,omitzero"`
	Question *event.Question  `json:"question,omitzero"`
	// Routine names the routine of the user that started the session.
	Routine *event.RoutineRun `json:"routine,omitzero"`
	// WorkflowPending fences a committed dispatch whose first input is missing.
	WorkflowPending bool `json:"workflow_pending,omitzero"`
	// Goal is the session's goal, with "auditing" as its status while
	// Jev judges its last turn.
	Goal *event.GoalState `json:"goal,omitzero"`
	// Watchers counts the clients that follow the session now.
	Watchers int `json:"watchers,omitzero"`
	// Jev is the last completion audit of the session's last turn, or
	// a verdict of "checking" while it waits for one; the server fills
	// it when listing.
	Jev *event.Verdict `json:"jev,omitzero"`
}

// Ended describes how a turn ended: event.Done, event.Interrupted, or
// event.Failed with its error.
type Ended = api.Ended

// PendingApproval is a waiting approval and the arguments of its call in
// one line.
type PendingApproval = api.PendingApproval

// PlanProgress carries the ordered plan steps for listings, with summary
// fields retained for clients that do not display detailed steps.
type PlanProgress = api.PlanProgress

func planProgress(plan *event.Plan) *PlanProgress {
	if plan == nil {
		return nil
	}
	done, total, current := plan.Progress()
	return &PlanProgress{
		Title:   plan.Title,
		Done:    done,
		Total:   total,
		Current: current,
		Steps:   slices.Clone(plan.Steps),
	}
}

// Session statuses.
const (
	StatusIdle     = api.StatusIdle
	StatusRunning  = api.StatusRunning
	StatusApproval = api.StatusApproval
	StatusQuestion = api.StatusQuestion
	StatusClosed   = api.StatusClosed
)

// newSession returns a session of deps whose log is j. parent is the
// session's parent link, nil for a session that is not a subagent.
func newSession(
	deps *Deps,
	j *journal,
	cwd string,
	env []string,
	parent *event.Parent,
	project string,
	restricted ...bool,
) *Session {
	shells := shell.New(env)
	shells.Changed = deps.touch
	s := &Session{}
	s.followCtx, s.followCancel = context.WithCancel(context.Background())
	s.changed = make(chan struct{})
	// a child session never starts subagents of its own
	var subagents tool.Subagents
	if deps.Subagents != nil && parent == nil {
		subagents = &delegator{s: s, transport: deps.Subagents}
	}
	var tools *tool.Set
	if len(restricted) == 0 || !restricted[0] {
		tools, project = s.makeTools(cwd, shells, subagents, parent, project, deps)
	}

	*s = Session{
		followCtx: s.followCtx, followCancel: s.followCancel, changed: s.changed,
		deps:    deps,
		project: project,
		journal: j,
		shells:  shells,
		env:     env,
		tools:   tools,
		subs:    make(map[*Subscription]struct{}),

		approving: make(chan struct{}, 1),
		asking:    make(chan struct{}, 1),
	}
	return s
}

// Info returns a summary of the session.
func (s *Session) Info() Info {
	s.mu.Lock()
	defer s.mu.Unlock()
	info := Info{
		Aside: s.state.Session.Aside, AsideClosing: s.state.AsideClosing,
		SourceSeq:  s.state.SourceSeq(),
		Label:      cloneCompanionLabel(s.state.Label),
		ID:         s.state.Session.ID,
		Fork:       s.state.Session.Fork,
		Cwd:        s.state.Session.Cwd,
		General:    s.state.Session.General,
		Created:    s.state.Created,
		Title:      s.state.Title,
		Meta:       meta(s.state.Meta),
		Status:     StatusIdle,
		Controller: s.controller,
		// the parent link never changes once the session starts.
		Parent:          s.state.Session.Parent,
		Routine:         routineInfo(s.state.Session.Routine),
		WorkflowPending: workflowPending(&s.state),
		Plan:            planProgress(s.state.Plan),
		Model:           s.state.Session.Settings.Model,
		Effort:          s.state.Session.Settings.Effort,
		Ended:           ended(s.state.Ended, s.state.EndTime),

		Watchers: len(s.subs),
		Goal:     s.goalLocked(),
	}
	if s.state.Turn != "" {
		info.Turn, info.Activity, info.Started = s.state.Turn, s.activity, s.state.TurnStart
	}
	info.Approval = s.pendingApprovalLocked()
	if q := s.state.Question; q != nil {
		question := *q
		info.Question = &question
	}
	if info.Meta != nil && info.Meta.Title != nil {
		info.Title = info.Meta.Title.Text
	}
	info.Updated = s.state.Updated()
	info.managed(s.state)
	info.Archive = copyArchive(s.state.Archive)
	info.Review = s.state.Review.Copy()
	for _, p := range s.shells.List() {
		if p.Running {
			info.Shells++
		}
	}
	switch {
	case s.state.Closed:
		info.Status = StatusClosed
	case s.state.Approval != nil:
		info.Status = StatusApproval
	case s.state.Question != nil:
		info.Status = StatusQuestion
	case s.state.Turn != "":
		info.Status = StatusRunning
	}
	return info
}

// meta returns m for a listing, nil when nothing is set.
func meta(m event.Meta) *event.Meta {
	if m == (event.Meta{}) {
		return nil
	}
	return &m
}

func ended(end *event.TurnEnd, at time.Time) *Ended {
	if end == nil {
		return nil
	}
	// a listing shows the start of a long error; the log keeps all of it.
	const errorRunes = 300
	text := end.Error
	count := 0
	for i := range text {
		if count == errorRunes {
			text = text[:i] + "..."
			break
		}
		count++
	}
	if !utf8.ValidString(text) {
		text = string([]rune(text))
	}
	return &Ended{Turn: end.ID, Time: at, Status: end.Status, Error: text}
}

// pendingApprovalLocked returns the waiting approval with the hint of
// its call, which is among the open calls while the approval waits.
func (s *Session) pendingApprovalLocked() *PendingApproval {
	approval := s.state.Approval
	if approval == nil {
		return nil
	}
	pending := &PendingApproval{Approval: *approval}
	for _, call := range s.state.OpenCalls() {
		if call.ID == approval.CallID {
			pending.Hint = tool.CallHint(call)
		}
	}
	return pending
}

// Claim makes client the controller of the session.
func (s *Session) Claim(client string) {
	_ = s.TryClaim(client)
}

// TryClaim refuses new control claims after accepted aside close intent.
func (s *Session) TryClaim(client string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.AsideClosing {
		return ErrClosed
	}
	s.claimLocked(client)
	return nil
}

func (s *Session) claimLocked(client string) {
	if s.state.AsideClosing {
		return
	}
	s.controller = client
	s.broadcastLocked(event.Event{
		Time: time.Now(), Type: event.TypeControl, Control: &event.Control{Client: client},
	})
}

// PutBlob stores an attachment for a later input and describes it.
func (s *Session) PutBlob(data []byte) (llm.Attachment, error) {
	s.mu.Lock()
	if s.closing {
		s.mu.Unlock()
		return llm.Attachment{}, ErrClosed
	}
	s.saves.Add(1)
	s.mu.Unlock()
	defer s.saves.Done()
	return s.blobs.put(data)
}

// Blob reads a stored attachment by its ref.
func (s *Session) Blob(ref string) ([]byte, error) {
	return s.blobs.get(ref)
}

// Submit accepts input from client. A retried input with a durably accepted id
// is accepted again without effect, even from a client that lost control
// since. Input with a review gets the review's text. An idle session
// starts a turn.
func (s *Session) Submit(client string, input event.Input) error {
	s.mu.Lock()
	known := s.knownInputLocked(client, input.ID)
	s.mu.Unlock()
	if known {
		return nil
	}
	if err := s.verifyWorkspace(); err != nil {
		return err
	}
	input, err := s.prepare(input)
	if err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.submitLocked(client, input)
}

func (s *Session) knownInputLocked(client, id string) bool {
	if !s.state.Seen(id) {
		return false
	}
	if s.recovery == nil {
		return true
	}
	if s.journal.pending != nil {
		pending := s.events[len(s.events)-1].Input
		if pending != nil && pending.ID == id {
			return false
		}
	}
	// losing control cannot undo accepted input, but cannot authorize recovery.
	return s.controller != "" && s.controller != client
}

func (s *Session) submitLocked(client string, input event.Input) error {
	if s.knownInputLocked(client, input.ID) {
		return nil
	}
	if err := s.recoverSubmitLocked(client); err != nil {
		return err
	}
	if s.state.Seen(input.ID) {
		if s.state.Turn == "" {
			s.startTurnLocked()
		}
		return nil
	}
	if err := s.actionLocked(client); err != nil {
		return err
	}
	if err := s.validateInputLocked(&input); err != nil {
		return err
	}

	if err := s.appendLocked(event.Event{Type: event.TypeInput, Input: &input}); err != nil {
		return err
	}
	if s.state.Turn == "" {
		s.startTurnLocked()
	}
	return nil
}

// prepare writes what the server owns of an input: the text of its
// review or voice delegation and the descriptions of its attachments. It reads the blob
// store, so it runs before the lock: disk work never holds the session.
func (s *Session) prepare(input event.Input) (event.Input, error) {
	if input.Review != nil {
		if err := input.Review.Check(); err != nil {
			return input, err
		}
		// the model reads the review as the server writes it, whatever
		// text the client sent.
		input.Text = input.Review.Text()
	}
	if input.Voice != nil {
		if err := input.Voice.Check(input.Text); err != nil {
			return input, err
		}
		input.Text = input.Voice.Text(input.Text)
	}
	attachments, err := s.blobs.resolve(input.Attachments)
	input.Attachments = attachments
	return input, err
}

// Configure switches the provider, model, or effort from the next turn
// on. A change to the current settings records nothing.
func (s *Session) Configure(client string, change event.Change) error {
	expected, err := s.checkAsideSettings(client, change)
	if err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return err
	}
	current := s.state.Session.Settings
	if expected != nil && current != *expected {
		return ErrBusy
	}
	if change.Provider == current.Provider {
		change.Provider = ""
	}
	if change.Model == current.Model {
		change.Model = ""
	}
	if change.Effort == current.Effort {
		change.Effort = ""
	}
	if change == (event.Change{}) {
		return nil
	}
	return s.appendLocked(event.Event{
		Time: time.Now(), Type: event.TypeSettings, Settings: &change,
	})
}

// Limits of what a person may set of a session.
const (
	maxMetaTitle       = 80
	maxMetaDescription = 600
)

// SetMeta records a person's title or description. It changes no turn, so
// client need not control the session, and a closed session may still be
// renamed; the event names the client. An edit to the current values
// records nothing.
func (s *Session) SetMeta(client string, change event.MetaChange) error {
	return s.SetMetaIfTitle(client, change, nil)
}

// SetMetaIfTitle applies an edit only if the current title still matches
// expected. A nil expected title makes the edit unconditional. A mismatch
// records nothing, so a refresh cannot discard a newer rename.
func (s *Session) SetMetaIfTitle(
	client string,
	change event.MetaChange,
	expected *event.Edited,
) error {
	change, err := cleanMeta(change)
	if err != nil {
		return err
	}
	change.Client = client
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.broken != nil {
		return s.broken
	}
	current := s.state.Meta
	if !matchesTitle(current.Title, expected) {
		return nil
	}
	if same(current.Title, change.Title) {
		change.Title = nil
	}
	if same(current.Description, change.Description) {
		change.Description = nil
	}
	if change.Title == nil && change.Description == nil {
		return nil
	}
	return s.appendLocked(event.Event{Type: event.TypeMeta, Meta: &change})
}

func matchesTitle(current, expected *event.Edited) bool {
	return expected == nil || (current != nil && current.Text == expected.Text &&
		current.Client == expected.Client && current.Time.Equal(expected.Time))
}

// cleanMeta trims an edit and checks its sizes: a title is one line.
func cleanMeta(change event.MetaChange) (event.MetaChange, error) {
	if change.Title == nil && change.Description == nil {
		return change, errors.New("set a title, a description, or both")
	}
	if change.Title != nil {
		title := strings.Join(strings.Fields(*change.Title), " ")
		if utf8.RuneCountInString(title) > maxMetaTitle {
			return change, fmt.Errorf("a title has at most %d characters", maxMetaTitle)
		}
		change.Title = &title
	}
	if change.Description != nil {
		description := strings.TrimSpace(*change.Description)
		if utf8.RuneCountInString(description) > maxMetaDescription {
			return change, fmt.Errorf(
				"a description has at most %d characters", maxMetaDescription)
		}
		change.Description = &description
	}
	return change, nil
}

// same reports whether setting text would leave the field as it is.
func same(current *event.Edited, text *string) bool {
	if text == nil {
		return true
	}
	if current == nil {
		return *text == ""
	}
	return current.Text == *text
}

// Discard removes pending input without interrupting a running turn. A known
// input that was already delivered or discarded is a harmless no-op.
func (s *Session) Discard(client, inputID string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return err
	}
	if !event.ValidID(inputID) {
		return errors.New("input needs an id of 32 lowercase hex characters")
	}
	if !s.state.Seen(inputID) {
		return errors.New("no such input")
	}
	for _, input := range s.state.Queue() {
		if input.ID == inputID {
			return s.endLocked(event.Event{
				Type:    event.TypeDiscard,
				Discard: &event.Discard{Input: inputID, Reason: "removed by user"},
			})
		}
	}
	return nil
}

// Interrupt cancels turn if it is still running.
func (s *Session) Interrupt(client, turn string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.interruptActionLocked(client); err != nil {
		return err
	}
	if s.state.Turn == turn {
		// stopping the turn never waits on recording the pause.
		if s.cancel != nil {
			s.cancel()
		}
		return s.pauseDelegationsLocked()
	}
	return nil
}

// Decide answers the waiting approval. A decision for an approval that no
// longer waits is ignored, so only the first answer counts.
func (s *Session) Decide(client string, decision event.Decision) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return err
	}
	if s.state.Approval == nil || s.state.Approval.ID != decision.Approval {
		return nil
	}
	err := s.appendLocked(event.Event{Type: event.TypeDecision, Decision: &decision})
	if err != nil {
		return err
	}
	if s.decision != nil {
		s.decision <- decision.Approved
		s.decision = nil
	}
	return nil
}

// Answer answers the waiting question. An answer for a question that no
// longer waits is ignored, so only the first answer counts.
func (s *Session) Answer(client string, answer event.Answer) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return err
	}
	question := s.state.Question
	if question == nil || question.ID != answer.Question {
		return nil
	}
	if err := tool.CheckReplies(question.Questions, answer.Answers); err != nil {
		return err
	}
	answer.Reason = ""
	if err := s.appendLocked(event.Event{Type: event.TypeAnswer, Answer: &answer}); err != nil {
		return err
	}
	if s.answer != nil {
		s.answer <- answer.Answers
		s.answer = nil
	}
	return nil
}

// Waiting reports whether a session of status waits for its reader.
func Waiting(status string) bool {
	return api.Waiting(status)
}

// actionLocked checks that client may act on the session. A session that
// nobody controls is claimed by the first client that acts, and attached
// clients hear of it as of any claim.
func (s *Session) actionLocked(client string) error {
	if s.state.Session.Companion != nil {
		return ErrNotFound
	}
	switch {
	case s.broken != nil:
		return s.broken
	case s.closing || s.state.Closed || s.state.AsideClosing:
		return ErrClosed
	case s.controller == "":
		s.claimLocked(client)
	case s.controller != client:
		return ErrNotController
	}
	return nil
}

// Close ends the session for client: it interrupts the running turn,
// stops running children, drops queued input, stops the session's
// processes, and records the end.
// A broken session can still be closed, which stops its processes.
func (s *Session) Close(client string) error {
	s.mu.Lock()
	aside := s.state.Session.Aside != nil
	s.mu.Unlock()
	if aside {
		return s.CloseAside(client)
	}
	s.mu.Lock()
	if s.state.Closed {
		s.mu.Unlock()
		return nil
	}
	// a concurrent close is awaited, so archive cleanup starts after it.
	if s.closeDone != nil {
		done := s.closeDone
		s.mu.Unlock()
		<-done
		s.mu.Lock()
		defer s.mu.Unlock()
		return s.closeErr
	}
	if s.controller != "" && s.controller != client {
		s.mu.Unlock()
		return ErrNotController
	}
	s.closeDone = make(chan struct{})
	s.closing = true
	s.mu.Unlock()
	stopErr := s.stop()
	s.stopChildren()
	s.mu.Lock()
	defer s.mu.Unlock()
	err := s.discardLocked("the session was closed")
	s.closeErr = errors.Join(stopErr, err, s.endLocked(event.Event{Type: event.TypeClose}))
	close(s.closeDone)
	if !s.state.Closed {
		// a close that could not record itself can be retried; waiters
		// already hold this attempt's channel and read its error.
		s.closeDone = nil
	}
	return s.closeErr
}

// shutdown stops the session for a server stop. The log stays open for a
// later load, which recovers anything left unfinished.
func (s *Session) shutdown() error {
	stopErr := s.stop()
	s.mu.Lock()
	defer s.mu.Unlock()
	for sub := range s.subs {
		s.dropLocked(sub)
	}
	return errors.Join(stopErr, s.journal.close())
}

// stop refuses new turns, ends the running one, and stops the session's
// processes.
func (s *Session) stop() error {
	s.mu.Lock()
	s.closing = true
	s.followCancel()
	if s.cancel != nil {
		s.cancel()
	}
	if s.cancelAudit != nil {
		s.cancelAudit()
	}
	if s.cancelSide != nil {
		s.cancelSide()
	}
	s.mu.Unlock()
	s.saves.Wait()
	s.turns.Wait()
	s.sides.Wait()
	s.followers.Wait()
	s.shells.Close()
	return s.browser.Close()
}

// discardLocked drops queued input.
func (s *Session) discardLocked(reason string) error {
	var err error
	for _, input := range s.state.Queue() {
		err = errors.Join(err, s.endLocked(event.Event{
			Type: event.TypeDiscard, Discard: &event.Discard{Input: input.ID, Reason: reason},
		}))
	}
	return err
}

// appendLocked persists e, folds it into the state, and delivers it. An
// event that would make the log too long, or that the fold rejects,
// changes nothing. Events a client waits on are synced.
func (s *Session) appendLocked(e event.Event) error {
	return s.appendWithin(e, maxLogBytes)
}

// endLocked appends an event that ends a turn or the session. It may use
// headroom above the size limit, so that a full log can still end.
func (s *Session) endLocked(e event.Event) error {
	return s.appendWithin(e, maxLogBytes+endingHeadroom)
}

func (s *Session) appendWithin(e event.Event, limit int64) error {
	if s.broken != nil {
		return s.broken
	}
	e.Seq, e.Time = s.state.LastSeq+1, time.Now()
	data, err := encode(e)
	if err != nil {
		return err
	}
	if err := s.journal.fits(len(data), limit); err != nil {
		return err
	}
	if err := s.state.Apply(e); err != nil {
		return err
	}
	s.events = append(s.events, e)
	err = s.journal.write(data, durable(e.Type))
	// a session that is not listed yet is read from its log.
	s.deps.touch()
	if err != nil {
		s.journalFailedLocked(err)
		return err
	}
	s.publishLocked(e)
	return nil
}

// publishLocked delivers an already folded event after its journal write succeeds.
func (s *Session) publishLocked(e event.Event) {
	close(s.changed)
	s.changed = make(chan struct{})
	s.broadcastLocked(e)
	if s.deps.Changed != nil && notable(e.Type) {
		s.deps.Changed(s.state.Session.ID, e.Type)
	}
}

// notable reports whether an event of kind changes what a session asks
// of its reader, which notifications follow.
func notable(kind string) bool {
	switch kind {
	case event.TypeTurnStart, event.TypeTurnEnd, event.TypeApproval, event.TypeDecision,
		event.TypeQuestion, event.TypeAnswer, event.TypeClose, event.TypeGoal, event.TypeArchiveReview:
		return true
	}
	return false
}

func durable(kind string) bool {
	switch kind {
	case event.TypeBugReport, event.TypeMail:
		return true
	case event.TypeObservation:
		return true
	case event.TypeAsideClose, event.TypeArchiveReview, event.TypeArchive,
		event.TypeCompact,
		event.TypePrompt,
		event.TypePlanning,
		event.TypeFileEdit,
		event.TypeSession,
		event.TypeInput,
		event.TypeDiscard,
		event.TypeGoal,
		event.TypeDecision,
		event.TypeTurnEnd,
		event.TypeClose,
		event.TypeApproval,
		event.TypeQuestion,
		event.TypeAnswer,
		event.TypeMeta,
		event.TypeMemory,
		event.TypeDelegation,
		event.TypeCompactAttempt:
		return true
	}
	return false
}

// Subscription delivers the events of a session to one client: first the
// replay, then live events on C until the subscription ends.
type Subscription struct {
	// Replay holds the persisted events after the requested sequence.
	Replay []event.Event
	// Live describes the session at the moment replay ends.
	Live event.Live
	// C delivers later events. It is closed when the subscription ends,
	// for example because the client fell too far behind.
	C <-chan event.Event

	ch chan event.Event
	s  *Session
	// lines is where the replay is in the log, nil when the log cannot
	// serve it.
	lines *logLines
}

// Subscribe returns the events after seq and keeps delivering new ones.
// A non-empty claim makes that client the controller first, so that the
// live state names it.
func (s *Session) Subscribe(after uint64, claim string) (*Subscription, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	last := len(s.events)
	if s.journal.pending != nil {
		// the folded tail is not replayable until its uncertain write is repaired.
		last = len(s.journal.ends)
	}
	if after > uint64(last) {
		return nil, ErrCursor
	}
	if claim != "" {
		s.claimLocked(claim)
	}
	ch := make(chan event.Event, subscriberBuffer)
	sub := &Subscription{
		// events in the log never change, so the replay shares them.
		Replay: slices.Clip(s.events[after:last]),
		Live: event.Live{
			Status:     event.Status{Activity: s.activity, Compaction: s.compaction},
			Controller: s.controller,
			Text:       s.partial.String(),
		},
		C:     ch,
		ch:    ch,
		s:     s,
		lines: s.logLinesLocked(int(after)),
	}
	s.subs[sub] = struct{}{}
	s.deps.touch()
	return sub, nil
}

// Close ends the subscription.
func (sub *Subscription) Close() {
	sub.s.mu.Lock()
	defer sub.s.mu.Unlock()
	sub.s.dropLocked(sub)
}

func (s *Session) dropLocked(sub *Subscription) {
	if _, ok := s.subs[sub]; ok {
		delete(s.subs, sub)
		close(sub.ch)
		s.deps.touch()
	}
}

// broadcastLocked delivers e without blocking. A subscriber that cannot
// keep up misses live frames, and is dropped on a persisted event, which it
// would otherwise lose.
func (s *Session) broadcastLocked(e event.Event) {
	// frames carry what a listing shows besides the log: the activity,
	// the controller.
	s.deps.touch()
	for sub := range s.subs {
		select {
		case sub.ch <- e:
		default:
			if e.Seq != 0 {
				s.dropLocked(sub)
			}
		}
	}
}

func (s *Session) validateInputLocked(input *event.Input) error {
	if !event.ValidID(input.ID) || (input.Mode != event.Steer && input.Mode != event.Queue) {
		return errors.New(
			"input needs an id of 32 lowercase hex characters and a mode of steer or queue",
		)
	}
	if input.Resume == "" {
		return nil
	}
	if input.ID != input.Resume || s.state.Paused != input.Resume || input.Mode != event.Steer {
		return errors.New(
			"compaction recovery is stale; refresh the session and send a new message",
		)
	}
	if input.Review != nil || input.Voice != nil || len(input.Attachments) != 0 {
		return errors.New("compaction recovery cannot carry attachments, review or voice input")
	}
	input.Text = "Continue from where you stopped."
	return nil
}

func (s *Session) checkAsideSettings(client string, change event.Change) (*event.Settings, error) {
	s.mu.Lock()
	if s.state.Session.Aside == nil {
		s.mu.Unlock()
		return nil, nil
	}
	if err := s.actionLocked(client); err != nil {
		s.mu.Unlock()
		return nil, err
	}
	current := s.state.Session.Settings
	s.mu.Unlock()
	settings := current
	if change.Provider != "" {
		settings.Provider = change.Provider
	}
	if change.Model != "" {
		settings.Model = change.Model
	}
	if change.Effort != "" {
		settings.Effort = change.Effort
	}
	if s.deps.Runtime == nil {
		return nil, errors.New("asides require a native provider")
	}
	runtime, err := s.deps.Runtime(settings)
	if err != nil {
		return nil, err
	}
	if _, ok := runtime.(agent.SideQuestioner); !ok {
		return nil, errors.New("asides require a native provider")
	}
	return &current, nil
}

func (s *Session) makeTools(
	cwd string,
	shells *shell.Manager,
	subagents tool.Subagents,
	parent *event.Parent,
	project string,
	deps *Deps,
) (*tool.Set, string) {
	tools := tool.New(cwd, shells, subagents).Deciding(deps.Decide).WithSessions(s.sessionTool)
	if deps.BugReportWake != nil {
		tools = tools.Reporting(s.reportBug)
	}
	// a child session has no reader to answer questions.
	if parent == nil {
		tools = tools.Asking()
	}
	if deps.Memory != nil {
		tools = tools.Remembering(deps.Memory)
		if project == "" {
			project = deps.Memory.Project(cwd)
		}
	}
	return tools, project
}

func (s *Session) interruptActionLocked(client string) error {
	if !s.state.AsideClosing {
		return s.actionLocked(client)
	}
	if s.broken != nil {
		return s.broken
	}
	if s.state.Closed {
		return ErrClosed
	}
	if s.controller != "" && s.controller != client {
		return ErrNotController
	}
	return nil
}
