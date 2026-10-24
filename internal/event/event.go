// Package event preserves internal names for the portable session protocol.
// The single fold is implemented in sdk/go/event.
package event

import (
	"time"

	portable "github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

// Event constants preserve protocol identities and values.
const (
	TypePrompt            = portable.TypePrompt
	TypeArchive           = portable.TypeArchive
	TypeArchiveReview     = portable.TypeArchiveReview
	TypeAsideClose        = portable.TypeAsideClose
	TypeObservation       = portable.TypeObservation
	TypeCompanionExchange = portable.TypeCompanionExchange
	TypeCompanionBoundary = portable.TypeCompanionBoundary
	TypeDiagramRepair     = portable.TypeDiagramRepair
	TypeDelete            = portable.TypeDelete
	TypeFileEdit          = portable.TypeFileEdit
	TypeSession           = portable.TypeSession
	TypeInput             = portable.TypeInput
	TypeDiscard           = portable.TypeDiscard
	TypeTurnStart         = portable.TypeTurnStart
	TypeMessage           = portable.TypeMessage
	TypeApproval          = portable.TypeApproval
	TypeDecision          = portable.TypeDecision
	TypeQuestion          = portable.TypeQuestion
	TypeAnswer            = portable.TypeAnswer
	TypeTurnEnd           = portable.TypeTurnEnd
	TypeCompact           = portable.TypeCompact
	TypeCompactAttempt    = portable.TypeCompactAttempt
	TypeClose             = portable.TypeClose
	TypeSettings          = portable.TypeSettings
	TypeMeta              = portable.TypeMeta
	TypeMemory            = portable.TypeMemory
	TypeDelegation        = portable.TypeDelegation
	TypeChildActivity     = portable.TypeChildActivity
	TypeStatus            = portable.TypeStatus
	TypeText              = portable.TypeText
	TypeLive              = portable.TypeLive
	TypeControl           = portable.TypeControl
	TypePing              = portable.TypePing
	Steer                 = portable.Steer
	Queue                 = portable.Queue
	Done                  = portable.Done
	Interrupted           = portable.Interrupted
	Failed                = portable.Failed
	FullAccess            = portable.FullAccess
	Ask                   = portable.Ask
	MarkRef               = portable.MarkRef
	MarkFile              = portable.MarkFile
	TestPass              = portable.TestPass
	TestFail              = portable.TestFail
	TestSkip              = portable.TestSkip
	MaxBefore             = portable.MaxBefore
	StepPending           = portable.StepPending
	StepInProgress        = portable.StepInProgress
	StepDone              = portable.StepDone
	LabelWorking          = portable.LabelWorking
	LabelWaiting          = portable.LabelWaiting
	LabelDone             = portable.LabelDone
	LabelBlocked          = portable.LabelBlocked
	ReasonCompaction      = portable.ReasonCompaction
	TypeGoal              = portable.TypeGoal
	GoalSet               = portable.GoalSet
	GoalEdit              = portable.GoalEdit
	GoalPause             = portable.GoalPause
	GoalResume            = portable.GoalResume
	GoalClear             = portable.GoalClear
	GoalAudit             = portable.GoalAudit
	GoalWorking           = portable.GoalWorking
	GoalVerified          = portable.GoalVerified
	GoalPaused            = portable.GoalPaused
	GoalCleared           = portable.GoalCleared
	DefaultGoalBudget     = portable.DefaultGoalBudget
	MaxGoalBudget         = portable.MaxGoalBudget
	MaxObjective          = portable.MaxObjective
	LevelSession          = portable.LevelSession
	LevelProject          = portable.LevelProject
	LevelMachine          = portable.LevelMachine
	ChangeAdd             = portable.ChangeAdd
	ChangeUpdate          = portable.ChangeUpdate
	ChangeForget          = portable.ChangeForget
	ChangeRestore         = portable.ChangeRestore
	ChangePin             = portable.ChangePin
	ChangeUnpin           = portable.ChangeUnpin
	ChangeMove            = portable.ChangeMove
	ChangeRevert          = portable.ChangeRevert
	MemoryAdd             = portable.MemoryAdd
	MemoryUpdate          = portable.MemoryUpdate
	MemoryForget          = portable.MemoryForget
	MemorySearch          = portable.MemorySearch
	MemoryHeader          = portable.MemoryHeader
	TypePlanning          = portable.TypePlanning
	CommentDiff           = portable.CommentDiff
	CommentText           = portable.CommentText
	CommentPrompt         = portable.CommentPrompt
	CommentTool           = portable.CommentTool
	CommentTest           = portable.CommentTest
	CommentPlan           = portable.CommentPlan
	CommentQuestion       = portable.CommentQuestion
	VerdictVerified       = portable.VerdictVerified
	VerdictNotDone        = portable.VerdictNotDone
	VerdictUncertain      = portable.VerdictUncertain
	VerdictChecking       = portable.VerdictChecking
	VerdictUnavailable    = portable.VerdictUnavailable
	TypeVoice             = portable.TypeVoice
	VoiceStart            = portable.VoiceStart
	VoiceUtterance        = portable.VoiceUtterance
	VoiceEnd              = portable.VoiceEnd
	VoiceUser             = portable.VoiceUser
	VoiceAssistant        = portable.VoiceAssistant
	VoiceHeader           = portable.VoiceHeader
	TypeWorkspaceBase     = portable.TypeWorkspaceBase
	TypeWorkspaceReady    = portable.TypeWorkspaceReady
	TypeWorkspaceError    = portable.TypeWorkspaceError
)

// Archive records a cleanup intent or a completed keep/remove decision.
// Force is deliberately not persisted: each destructive retry needs consent.
type Archive = portable.Archive

// ArchiveReview is the immutable approved archive record.
type ArchiveReview = portable.ArchiveReview

// Aside captures immutable execution policy and creation identity.
type Aside = portable.Aside

// CompactAttempt records a compaction request without its input or partial
// output. Started identifies the compaction operation within Turn. A started
// record without a finished record has an unknown outcome, including on replay.
type CompactAttempt = portable.CompactAttempt

// Companion is an immutable observer relationship, never a subagent parent.
type Companion = portable.Companion

// Milestone links a host-owned stable identity to recorded source evidence.
type Milestone = portable.Milestone

// Observation atomically publishes label, milestone changes and source coverage.
type Observation = portable.Observation

// CompanionExchange preserves input, visible reply, model usage and pending publication.
type CompanionExchange = portable.CompanionExchange

// CompanionBoundary resets continuation at an explicit accepted-state grounding.
type CompanionBoundary = portable.CompanionBoundary

// Delegation records immutable launch intent or a child observation.
type Delegation = portable.Delegation

// DelegationState is the durable state of one task, not later child turns.
type DelegationState = portable.DelegationState

// DeleteIntent records irreversible cleanup before removing any resources.
type DeleteIntent = portable.DeleteIntent

// DiagramRepair binds one correction attempt to an original answer.
type DiagramRepair = portable.DiagramRepair

// Event is one entry of a session log, or a live frame when Seq is zero.
// Exactly one payload field is set, matching Type.
type Event = portable.Event

// Change switches the provider, the model, or the reasoning effort of a
// session from its next turn on; an empty field keeps its value.
type Change = portable.Change

// MetaChange is a person's edit of what names a session: its title and
// its description. A nil field keeps its value, and an empty one clears
// it, so that the label routine's shows again. Client is the client that
// made the edit.
type MetaChange = portable.MetaChange

// Meta is what people set of a session; it wins over what the label
// routine writes. A nil field was never set or was cleared.
type Meta = portable.Meta

// Edited is text a person set, the client that set it, and when.
type Edited = portable.Edited

// Session starts a log.
type Session = portable.Session

// RoutineRun links a session to the routine that started it.
type RoutineRun = portable.RoutineRun

// Parent links a child session to the session and tool call that started
// it.
type Parent = portable.Parent

// Settings selects who runs the turns, the model, and how tools are
// approved. Provider names what runs the turns: empty is codex, ev's own
// loop with a Codex model; others, such as claude, are listed by the
// server. Model is a model of that provider.
type Settings = portable.Settings

// Input is text a client submitted. ID is chosen by the client, so that a
// retried submission is recognized. Input that carries a review has the
// review's text, which the server writes, and so has input that a voice
// conversation delegated. Attachments are images the client uploaded to
// the session first; the server fills all but their names.
type Input = portable.Input

// Discard drops queued input that will not run.
type Discard = portable.Discard

// TurnStart opens a turn.
type TurnStart = portable.TurnStart

// MCPCall identifies an advertised remote operation for event consumers only.
type MCPCall = portable.MCPCall

// Message is one conversation message. A user message names the input it
// delivered. A tool message reports whether the tool failed, and may carry
// facts about what the call did. Call and Run time the model call of an
// assistant message and the run of a tool call; older logs have neither.
type Message = portable.Message

// Mark is one link of an assistant message that clients draw: a claim
// linked to a tool result of the session, [words](ev:ref/sh3), or a file,
// [parse.go:12](parse.go#L12). Src spans the whole link and Text its
// words, as UTF-8 byte offsets into the message text, which keeps what
// the model wrote. The model never sees marks; older logs have none.
type Mark = portable.Mark

// ModelCall describes one model call, for clients to show; the model
// never sees it.
type ModelCall = portable.ModelCall

// Run describes when a tool ran: after its approval and after the calls
// before it, so a start later than the call's message is time it waited.
type Run = portable.Run

// Facts describe what a tool call did, for clients to show; the model
// never sees them. A call sets at most one field, except that a shell
// run may add Tests and a file change adds Diff; older logs have none.
type Facts = portable.Facts

// ShellFacts describe one observation of a shell process.
type ShellFacts = portable.ShellFacts

// TestFacts describe a test run that a shell command reported: the cases
// of each file (or package) and the totals.
type TestFacts = portable.TestFacts

// TestFile is one file, package, or test binary of a run. Tests counts
// its cases; the runner may report the count without listing them.
type TestFile = portable.TestFile

// TestCase is one test; Status is TestPass, TestFail, or TestSkip.
// Message and Location say why a case failed or was skipped.
type TestCase = portable.TestCase

// TestTotals count the cases of a run.
type TestTotals = portable.TestTotals

// EditFacts describe a file that edit_file or write_file changed. The
// hashes name the file's content before and after the change, so that a
// change made elsewhere in between shows; Before is the content before
// the session first changed the file, when it was text of at most
// MaxBefore bytes.
type EditFacts = portable.EditFacts

// FileChange is how a session changed one file, from before its first
// change to what the file holds now: Net, its diff, when the first
// version is known and the file is text, and Note, what a reader should
// know, such as a change made outside the session.
type FileChange = portable.FileChange

// DiffFacts describe how a file changed, as unified hunks numbered as the
// lines of the file before and after the change.
type DiffFacts = portable.DiffFacts

// Hunk is one changed region of a file with up to three lines of context
// around it. A range starts at its first line, from 1; an empty range
// starts at the line before it. Lines keep the hunk's first lines when
// the diff was cut.
type Hunk = portable.Hunk

// ReadFacts describe the lines read_file returned, numbered from 1; End
// is zero when the range starts past the end of the file.
type ReadFacts = portable.ReadFacts

// SearchFacts describe the results of glob_files or grep_files.
type SearchFacts = portable.SearchFacts

// SubagentFacts describe the child session of a subagent call. Status is
// the child's turn status, empty when the call ended before it was known.
type SubagentFacts = portable.SubagentFacts

// Plan is the work a session set out to do, as its last plan call wrote
// it: a short title, what done looks like, and the steps in order.
type Plan = portable.Plan

// Step is one step of a plan; Status is StepPending, StepInProgress, or
// StepDone.
type Step = portable.Step

// Label describes a session in a few words, written by a routine that
// reads its log: a title, what the session is for, what happened so far,
// and what is left. People may replace the title and the description
// (see Meta), never the summary.
type Label = portable.Label

// Approval asks for a decision on one tool call.
type Approval = portable.Approval

// Decision answers an approval.
type Decision = portable.Decision

// Question asks the reader one to four questions on behalf of an ask
// tool call; the turn waits for an answer.
type Question = portable.Question

// Query is one question with the options the model offers. The reader
// may always answer in their own words.
type Query = portable.Query

// Option is one answer the model offers.
type Option = portable.Option

// Answer answers a question. Answers holds one reply per query; an answer
// without replies withdraws the question and gives the reason.
type Answer = portable.Answer

// Reply answers one query with the indexes of the chosen options and
// free text, either of which may be empty.
type Reply = portable.Reply

// TurnEndReason identifies a terminal failure that needs specific recovery.
type TurnEndReason = portable.TurnEndReason

// TurnEnd closes a turn.
type TurnEnd = portable.TurnEnd

// Compact replaces the messages before Start with Summary or Replay in the model's
// context. The messages stay in the log. Call covers the compaction operation,
// including all attempts, reported usage, and backoffs. Token counts estimate
// context before and after; older logs have none of these diagnostics.
type Compact = portable.Compact

// CompactionProgress describes one transition of the compaction request.
type CompactionProgress = portable.CompactionProgress

// Status describes what a running turn is doing.
type Status = portable.Status

// Text continues the text that the model streams in turn Turn: Delta
// starts at byte Offset of the text of the current model call. The
// assistant message, or the end of the turn, replaces the streamed text.
type Text = portable.Text

// Live ends the replay of an attach and carries the in-memory state that
// no persisted event holds. Text is what the current model call streamed
// so far.
type Live = portable.Live

// Streamed is the text a client has of the model call that streams: Live
// starts it, Text frames extend it, and the assistant message or the end
// of the turn clears it. Gap is set when a frame was missed; the text then
// stays as it was until it clears.
type Streamed = portable.Streamed

// Control names the client that controls the session.
type Control = portable.Control

// ChildActivity is a bounded, live-only completion summary, never tool output.
type ChildActivity = portable.ChildActivity

// FileEdit records an explicit human save, independently of agent turns.
type FileEdit = portable.FileEdit

// Fork records the immutable source boundary of an independent conversation.
type Fork = portable.Fork

// GoalChange is the payload of a goal event.
type GoalChange = portable.GoalChange

// GoalState is the session's goal as the fold keeps it.
type GoalState = portable.GoalState

// Fact is one remembered fact: one or two sentences at a level. Scope is
// the session id of a session fact and the project key of a project
// fact; a machine fact has none. A forgotten fact is a tombstone that
// keeps its text, so that forgetting can be undone.
type Fact = portable.Fact

// FactSource says who wrote a fact or a change: a model's tool call in
// a session turn, a person through a client, or a routine.
type FactSource = portable.FactSource

// Version is a fact as one change left it, with the change, who made
// it, and why. A fact is its newest version.
type Version = portable.Version

// MemoryFacts describe a memory tool call: the facts it wrote, as they
// are now, or the facts a search found.
type MemoryFacts = portable.MemoryFacts

// Recall is what a memory message shows the model: facts it had not
// seen or that changed since it saw them, the ids of facts forgotten
// since, and how many more facts it could search.
type Recall = portable.Recall

// PlanningChange is a controller's explicit mode selection.
type PlanningChange = portable.PlanningChange

// PlanningState retains the ordinary draft path even after leaving the mode.
type PlanningState = portable.PlanningState

// Review is a reader's comments on parts of a session, sent as one input:
// a summary and the comments, each at the part it is about.
type Review = portable.Review

// Comment is one comment of a review. Kind says what it is about, Anchor
// is where a client shows it, Location and Quote say it for the model,
// and Suggestion is the text that should replace the quoted lines of a
// diff, when the reader wrote one.
type Comment = portable.Comment

// State is the fold of a session log. Its zero value is ready for the
// first event.
type State = portable.State

// Verdict is what Jev, an independent completion auditor, decided about
// one turn that ended claiming its work done: whether the transcript
// shows the asked work complete. A routine writes verdicts; the log never
// holds them.
type Verdict = portable.Verdict

// VerdictEvidence summarizes the transcript an audit sent: the objective
// it judged, how many messages and tool results it read, and whether
// some were left out or clipped.
type VerdictEvidence = portable.VerdictEvidence

// VerdictUsage counts the tokens of one audit.
type VerdictUsage = portable.VerdictUsage

// Voice is the payload of a voice event. By is the client that started
// the attachment; the server writes it.
type Voice = portable.Voice

// VoiceInput marks input that a voice conversation delegated: Request is
// the voice model's delegation id, Human the person's transcript, which
// is the intent, and Revision counts corrections of the same request.
type VoiceInput = portable.VoiceInput

// WorkflowSource is the observed source version that caused a run.
type WorkflowSource = portable.WorkflowSource

// WorkspaceIntent is the immutable target recorded before Git side effects.
// RequestHash fingerprints raw request presence/values, not current defaults
// or environment secrets. EndpointHash identifies the full validated endpoint.
type WorkspaceIntent = portable.WorkspaceIntent

// WorkspaceBase pins source and recipe before materialization.
type WorkspaceBase = portable.WorkspaceBase

// WorkspaceReady confirms the original binding and captures discovery before
// the runtime is published. A later resume never rediscovers these inputs.
type WorkspaceReady = portable.WorkspaceReady

// WorkspaceError is a safe, phase-specific failure, not raw Git output.
// It preserves the selected commit; a matching creation retry may continue.
type WorkspaceError = portable.WorkspaceError

// WorkspaceState is derived only by the session fold. The initial intent stays
// in Session.Workspace; a provisioning error never implies resource deletion.
type WorkspaceState = portable.WorkspaceState

// DiscoveryContext identifies an owned workspace without provisioning another.
// Only the executing manager may resolve it from its recorded owner binding.
type DiscoveryContext = portable.DiscoveryContext

// CompanionID gives every root one independent provider/cache identity.
func CompanionID(root string) string { return portable.CompanionID(root) }

// ObservationSource excludes observer and operational events from eligibility.
func ObservationSource(e Event) bool { return portable.ObservationSource(e) }

// CheckObservationLabel bounds generated content and rejects model-owned projection fields.
func CheckObservationLabel(l Label) error { return portable.CheckObservationLabel(l) }

// DiagramTarget hashes the complete original assistant text.
func DiagramTarget(text string) string { return portable.DiagramTarget(text) }

// ValidPermissions reports whether p names a permission mode.
func ValidPermissions(p string) bool { return portable.ValidPermissions(p) }

// NewModelCall describes a call that started at start and ended now.
func NewModelCall(start time.Time, response llm.Response) *ModelCall {
	return portable.NewModelCall(start, response)
}

// ForkEvents copies an exact inclusive message prefix and makes it idle.
// No payload in the returned log aliases the source.
func ForkEvents(source []Event, target string, seq uint64) ([]Event, error) {
	return portable.ForkEvents(source, target, seq)
}

// CheckGoal accepts a change a client may ask for.
func CheckGoal(c GoalChange) error { return portable.CheckGoal(c) }

// FoldGoal is the goal that the goal events of a log leave, nil when
// none was set; events of other types do not change it.
func FoldGoal(events []Event) *GoalState { return portable.FoldGoal(events) }

// NewID returns a random id for a session, an input, a turn, or an
// approval: 32 lowercase hex characters.
func NewID() string { return portable.NewID() }

// ValidID reports whether id has the form NewID returns.
func ValidID(id string) bool { return portable.ValidID(id) }

// ChildID returns the id of the session that the parent's tool call starts,
// so that a retried call finds the same child.
func ChildID(parent, call string) string { return portable.ChildID(parent, call) }

// TaskInputID returns the id of the task input submitted to a child, so
// that a retried submission is accepted once.
func TaskInputID(child string) string { return portable.TaskInputID(child) }

// Short returns the prefix of a session id that people see.
func Short(id string) string { return portable.Short(id) }

// ValidLevel reports whether level names a memory level.
func ValidLevel(level string) bool { return portable.ValidLevel(level) }

// IsMemory reports whether text is the text of a memory message.
func IsMemory(text string) bool { return portable.IsMemory(text) }

// Known reports whether this fold understands events of type t.
func Known(t string) bool { return portable.Known(t) }

// Title returns a one-line title of at most 80 characters for text.
func Title(text string) string { return portable.Title(text) }

// DelegationText attributes child data explicitly in model context.
func DelegationText(d DelegationState) string { return portable.DelegationText(d) }

// Prompt captures the instructions and tools prepared for a turn.
type Prompt = portable.Prompt

// InstructionSource identifies a frozen instruction file and its text.
type InstructionSource = portable.InstructionSource
