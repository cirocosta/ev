// Package event defines the events of a session and the fold that turns a
// log of them into state. A session is its log: the server and every
// client apply the same events with the same fold.
package event

import (
	"errors"
	"time"

	llm "github.com/cirocosta/ev/sdk/go/message"
	"github.com/cirocosta/ev/sdk/go/skill"
)

// Persisted event types.
const (
	TypeDelete         = "delete"
	TypeFileEdit       = "file.edit"
	TypeSession        = "session"
	TypeInput          = "input"
	TypeDiscard        = "discard"
	TypeTurnStart      = "turn.start"
	TypePrompt         = "prompt"
	TypeMessage        = "message"
	TypeApproval       = "approval"
	TypeDecision       = "decision"
	TypeQuestion       = "question"
	TypeAnswer         = "answer"
	TypeTurnEnd        = "turn.end"
	TypeCompact        = "compact"
	TypeCompactAttempt = "compact.attempt"
	TypeClose          = "close"
	TypeSettings       = "settings"
	TypeMeta           = "meta"
	TypeMemory         = "memory"
	TypeDelegation     = "delegation"
)

// Live-only frame types. They have no sequence number and are never
// persisted; a client may miss them.
const (
	TypeChildActivity = "child.activity"
	TypeStatus        = "status"
	TypeText          = "text"
	TypeLive          = "live"
	TypeControl       = "control"
	TypePing          = "ping"
)

// Input delivery modes.
const (
	// Steer delivers input to the running turn at its next step.
	Steer = "steer"
	// Queue delivers input as a later turn.
	Queue = "queue"
)

// Turn end statuses.
const (
	Done        = "done"
	Interrupted = "interrupted"
	Failed      = "error"
)

// Permission modes.
const (
	FullAccess = "full-access"
	Ask        = "ask"
)

// ValidPermissions reports whether p names a permission mode.
func ValidPermissions(p string) bool {
	return p == FullAccess || p == Ask
}

// Event is one entry of a session log, or a live frame when Seq is zero.
// Exactly one payload field is set, matching Type.
type Event struct {
	Mail              *Mail              `json:"mail,omitzero"`
	Prompt            *Prompt            `json:"prompt,omitzero"`
	BugReport         *BugReportChange   `json:"bug_report,omitzero"`
	Review            *ArchiveReview     `json:"review,omitzero"`
	DiagramRepair     *DiagramRepair     `json:"diagram_repair,omitzero"`
	Observation       *Observation       `json:"observation,omitzero"`
	CompanionExchange *CompanionExchange `json:"companion_exchange,omitzero"`
	CompanionBoundary *CompanionBoundary `json:"companion_boundary,omitzero"`
	Archive           *Archive           `json:"archive,omitzero"`
	Delete            *DeleteIntent      `json:"delete,omitzero"`
	Delegation        *Delegation        `json:"delegation,omitzero"`
	Seq               uint64             `json:"seq,omitzero"`
	Time              time.Time          `json:"time"`
	Type              string             `json:"type"`

	FileEdit       *FileEdit       `json:"file_edit,omitzero"`
	Session        *Session        `json:"session,omitzero"`
	Input          *Input          `json:"input,omitzero"`
	Discard        *Discard        `json:"discard,omitzero"`
	TurnStart      *TurnStart      `json:"turn_start,omitzero"`
	Message        *Message        `json:"message,omitzero"`
	Approval       *Approval       `json:"approval,omitzero"`
	Decision       *Decision       `json:"decision,omitzero"`
	Question       *Question       `json:"question,omitzero"`
	Answer         *Answer         `json:"answer,omitzero"`
	TurnEnd        *TurnEnd        `json:"turn_end,omitzero"`
	Compact        *Compact        `json:"compact,omitzero"`
	CompactAttempt *CompactAttempt `json:"compact_attempt,omitzero"`
	Settings       *Change         `json:"settings,omitzero"`
	Planning       *PlanningChange `json:"planning,omitzero"`
	Goal           *GoalChange     `json:"goal,omitzero"`
	Meta           *MetaChange     `json:"meta,omitzero"`
	Memory         *Version        `json:"memory,omitzero"`
	Voice          *Voice          `json:"voice,omitzero"`

	WorkspaceBase  *WorkspaceBase  `json:"workspace_base,omitzero"`
	WorkspaceReady *WorkspaceReady `json:"workspace_ready,omitzero"`
	WorkspaceError *WorkspaceError `json:"workspace_error,omitzero"`

	ChildActivity *ChildActivity `json:"child_activity,omitzero"`
	Status        *Status        `json:"status,omitzero"`
	Text          *Text          `json:"text,omitzero"`
	Live          *Live          `json:"live,omitzero"`
	Control       *Control       `json:"control,omitzero"`
}

// Change switches the provider, the model, or the reasoning effort of a
// session from its next turn on; an empty field keeps its value.
type Change struct {
	Provider string `json:"provider,omitzero"`
	Model    string `json:"model,omitzero"`
	Effort   string `json:"effort,omitzero"`
}

// MetaChange is a person's edit of what names a session: its title and
// its description. A nil field keeps its value, and an empty one clears
// it, so that the label routine's shows again. Client is the client that
// made the edit.
type MetaChange struct {
	Title       *string `json:"title,omitzero"`
	Description *string `json:"description,omitzero"`
	Client      string  `json:"client,omitzero"`
}

// Meta is what people set of a session; it wins over what the label
// routine writes. A nil field was never set or was cleared.
type Meta struct {
	Title       *Edited `json:"title,omitzero"`
	Description *Edited `json:"description,omitzero"`
}

// Edited is text a person set, the client that set it, and when.
type Edited struct {
	Text   string    `json:"text"`
	Client string    `json:"client,omitzero"`
	Time   time.Time `json:"time"`
}

// Session starts a log.
type Session struct {
	Aside     *Aside     `json:"aside,omitzero"`
	Companion *Companion `json:"companion,omitzero"`
	General   bool       `json:"general,omitzero"`
	Fork      *Fork      `json:"fork,omitzero"`
	ID        string     `json:"id"`
	Cwd       string     `json:"cwd"`
	// CacheKey inherits a fork's prefix routing; empty uses this session's ID.
	CacheKey string `json:"cache_key,omitzero"`
	// Workspace makes this an inert managed intent until workspace_ready.
	Workspace *WorkspaceIntent `json:"workspace,omitzero"`
	// Discovery carries the validated owned boundary for cwd children and /new.
	Discovery *DiscoveryContext `json:"discovery,omitzero"`
	// Instructions are the project instructions read when the session
	// started, so that a resumed session sees the same ones.
	InstructionSources []InstructionSource `json:"instruction_sources,omitzero"`
	Instructions       string              `json:"instructions,omitzero"`
	Settings           Settings            `json:"settings"`
	// Skills is the catalog discovered when the session started.
	Skills []skill.Skill `json:"skills,omitzero"`
	// Parent links a subagent's session to the session that started it.
	Parent *Parent `json:"parent,omitzero"`
	// Routine marks a session that a routine of the user started.
	Routine *RoutineRun `json:"routine,omitzero"`
}

// RoutineRun links a session to the routine that started it.
type RoutineRun struct {
	ID     string          `json:"id"`
	Name   string          `json:"name"`
	Source *WorkflowSource `json:"source,omitzero"`
	// input makes a committed dispatch recoverable before its first submission.
	Input *Input `json:"input,omitzero"`
}

// Parent links a child session to the session and tool call that started
// it.
type Parent struct {
	// Session is the parent's session id.
	Session string `json:"session"`
	// Machine is the parent's tailnet machine, empty when unknown.
	Machine string `json:"machine,omitzero"`
	// Call is the id of the parent's tool call.
	Call string `json:"call"`
}

// Check accepts a nil parent, or one with a session id and a call id.
func (p *Parent) Check() error {
	if p != nil && (!ValidID(p.Session) || p.Call == "") {
		return errors.New(
			"a parent needs a session id of 32 lowercase hex characters and a call id",
		)
	}
	return nil
}

// Settings selects who runs the turns, the model, and how tools are
// approved. Provider names what runs the turns: empty is codex, ev's own
// loop with a Codex model; others, such as claude, are listed by the
// server. Model is a model of that provider.
type Settings struct {
	Provider    string `json:"provider,omitzero"`
	Model       string `json:"model"`
	Effort      string `json:"effort,omitzero"`
	Permissions string `json:"permissions"`
}

// Input is text a client submitted. ID is chosen by the client, so that a
// retried submission is recognized. Input that carries a review has the
// review's text, which the server writes, and so has input that a voice
// conversation delegated. Attachments are images the client uploaded to
// the session first; the server fills all but their names.
type Input struct {
	Resume      string           `json:"resume,omitzero"`
	ID          string           `json:"id"`
	Text        string           `json:"text"`
	Mode        string           `json:"mode"`
	Review      *Review          `json:"review,omitzero"`
	Voice       *VoiceInput      `json:"voice,omitzero"`
	Attachments []llm.Attachment `json:"attachments,omitzero"`
}

// Discard drops queued input that will not run.
type Discard struct {
	Input  string `json:"input"`
	Reason string `json:"reason"`
}

// TurnStart opens a turn.
type TurnStart struct {
	ID string `json:"id"`
}

// MCPCall identifies an advertised remote operation for event consumers only.
type MCPCall struct {
	Server string `json:"server"`
	Tool   string `json:"tool"`
}

// Message is one conversation message. A user message names the input it
// delivered. A tool message reports whether the tool failed, and may carry
// facts about what the call did. Call and Run time the model call of an
// assistant message and the run of a tool call; older logs have neither.
type Message struct {
	Mail       string `json:"mail,omitzero"`
	Delegation string `json:"delegation,omitzero"`
	llm.Message
	MCPCalls    map[string]MCPCall `json:"mcp_calls,omitzero"`
	Input       string             `json:"input,omitzero"`
	Failed      bool               `json:"failed,omitzero"`
	Interrupted bool               `json:"interrupted,omitzero"`
	// Skipped marks a call closed before it ran, because new input arrived.
	Skipped bool       `json:"skipped,omitzero"`
	Facts   *Facts     `json:"facts,omitzero"`
	Call    *ModelCall `json:"call,omitzero"`
	Run     *Run       `json:"run,omitzero"`
	// Marks are the refs and file links of an answer, for clients to
	// draw; set only when the server's annotations are on.
	Marks []Mark `json:"marks,omitzero"`
	// Memory marks a user message that ev wrote to show the model what
	// it remembers; the message's text starts with MemoryHeader.
	Memory *Recall `json:"memory,omitzero"`
	// Skill marks instructions ev loaded for an explicit skill mention.
	Skill string `json:"skill,omitzero"`
	// Planning marks built-in guidance, not a message from the user.
	Planning bool `json:"planning,omitzero"`
	// Voice marks a user message that ev wrote with what was said in a
	// voice conversation that ended; its text starts with VoiceHeader.
	Voice bool `json:"voice,omitzero"`
}

// Mark kinds. An ev: link of another kind is recorded as invalid, so that
// clients count ev: links the same way.
const (
	MarkRef  = "ref"
	MarkFile = "file"
)

// Mark is one link of an assistant message that clients draw: a claim
// linked to a tool result of the session, [words](ev:ref/sh3), or a file,
// [parse.go:12](parse.go#L12). Src spans the whole link and Text its
// words, as UTF-8 byte offsets into the message text, which keeps what
// the model wrote. The model never sees marks; older logs have none.
type Mark struct {
	Kind string `json:"kind"`
	Src  [2]int `json:"src"`
	Text [2]int `json:"text"`
	// Ref is the shell id a ref names, and Calls the tool calls it
	// resolved to: the run, then its later polls.
	Ref   string   `json:"ref,omitzero"`
	Calls []string `json:"calls,omitzero"`
	// Path is a file link's path, relative to the session directory, with
	// the lines its fragment names (#L12 or #L12-L20).
	Path    string `json:"path,omitzero"`
	Line    int    `json:"line,omitzero"`
	EndLine int    `json:"end_line,omitzero"`
	// Invalid says why a link is drawn as plain words.
	Invalid string `json:"invalid,omitzero"`
}

// ModelCall describes one model call, for clients to show; the model
// never sees it.
type ModelCall struct {
	Start      time.Time `json:"start"`
	DurationMS int64     `json:"duration_ms"`
	// FirstOutputMS is the time to the first streamed output, zero when
	// none was streamed.
	FirstOutputMS int64 `json:"first_output_ms,omitzero"`
	// Retries counts requests after the first; RetryWaitMS is the time
	// spent waiting between them.
	Retries     int       `json:"retries,omitzero"`
	RetryWaitMS int64     `json:"retry_wait_ms,omitzero"`
	Usage       llm.Usage `json:"usage"`
}

// NewModelCall describes a call that started at start and ended now.
func NewModelCall(start time.Time, response llm.Response) *ModelCall {
	return &ModelCall{
		Start:         start,
		DurationMS:    time.Since(start).Milliseconds(),
		FirstOutputMS: response.Stats.FirstOutput.Milliseconds(),
		Retries:       response.Stats.Retries,
		RetryWaitMS:   response.Stats.RetryWait.Milliseconds(),
		Usage:         response.Usage,
	}
}

// Run describes when a tool ran: after its approval and after the calls
// before it, so a start later than the call's message is time it waited.
type Run struct {
	Start      time.Time `json:"start"`
	DurationMS int64     `json:"duration_ms"`
}

// Facts describe what a tool call did, for clients to show; the model
// never sees them. A call sets at most one field, except that a shell
// run may add Tests and a file change adds Diff; older logs have none.
type Facts struct {
	Shell    *ShellFacts    `json:"shell,omitzero"`
	Tests    *TestFacts     `json:"tests,omitzero"`
	Edit     *EditFacts     `json:"edit,omitzero"`
	Diff     *DiffFacts     `json:"diff,omitzero"`
	Read     *ReadFacts     `json:"read,omitzero"`
	Search   *SearchFacts   `json:"search,omitzero"`
	Subagent *SubagentFacts `json:"subagent,omitzero"`
	Plan     *Plan          `json:"plan,omitzero"`
	Memory   *MemoryFacts   `json:"memory,omitzero"`
}

// ShellFacts describe one observation of a shell process.
type ShellFacts struct {
	// ID names the process, as the shell tool's poll and stop take it.
	ID string `json:"id"`
	// ExitCode is nil while the process runs.
	ExitCode *int `json:"exit_code,omitzero"`
	// DurationMS is how long the process ran, or has run so far.
	DurationMS int64 `json:"duration_ms"`
	// Background is set when the process still ran after the call.
	Background  bool `json:"background,omitzero"`
	OutputBytes int  `json:"output_bytes"`
	OutputLines int  `json:"output_lines"`
	// Truncated is set when output was dropped before the model saw it.
	Truncated bool `json:"truncated,omitzero"`
}

// TestFacts describe a test run that a shell command reported: the cases
// of each file (or package) and the totals.
type TestFacts struct {
	// Runner is go, cargo, pytest, jest, or vitest.
	Runner string     `json:"runner"`
	Files  []TestFile `json:"files"`
	Totals TestTotals `json:"totals"`
}

// TestFile is one file, package, or test binary of a run. Tests counts
// its cases; the runner may report the count without listing them.
type TestFile struct {
	File  string     `json:"file"`
	Tests int        `json:"tests"`
	Cases []TestCase `json:"cases,omitzero"`
}

// TestCase is one test; Status is TestPass, TestFail, or TestSkip.
// Message and Location say why a case failed or was skipped.
type TestCase struct {
	Name       string `json:"name"`
	Status     string `json:"status"`
	DurationMS int64  `json:"duration_ms,omitzero"`
	Message    string `json:"message,omitzero"`
	Location   string `json:"location,omitzero"`
}

// Test case statuses.
const (
	TestPass = "pass"
	TestFail = "fail"
	TestSkip = "skip"
)

// TestTotals count the cases of a run.
type TestTotals struct {
	Tests   int `json:"tests"`
	Passed  int `json:"passed"`
	Failed  int `json:"failed"`
	Skipped int `json:"skipped"`
}

// EditFacts describe a file that edit_file or write_file changed. The
// hashes name the file's content before and after the change, so that a
// change made elsewhere in between shows; Before is the content before
// the session first changed the file, when it was text of at most
// MaxBefore bytes.
type EditFacts struct {
	Path       string `json:"path"`
	Added      int    `json:"added"`
	Removed    int    `json:"removed"`
	Created    bool   `json:"created,omitzero"`
	BeforeHash string `json:"before_hash,omitzero"`
	AfterHash  string `json:"after_hash,omitzero"`
	Before     string `json:"before,omitzero"`
}

// MaxBefore bounds the first version of a file that a log keeps.
const MaxBefore = 256 << 10

// FileChange is how a session changed one file, from before its first
// change to what the file holds now: Net, its diff, when the first
// version is known and the file is text, and Note, what a reader should
// know, such as a change made outside the session.
type FileChange struct {
	HumanEdits int        `json:"human_edits,omitzero"`
	Path       string     `json:"path"`
	Edits      int        `json:"edits"`
	Created    bool       `json:"created,omitzero"`
	Added      int        `json:"added"`
	Removed    int        `json:"removed"`
	Net        *DiffFacts `json:"net,omitzero"`
	Note       string     `json:"note,omitzero"`
}

// DiffFacts describe how a file changed, as unified hunks numbered as the
// lines of the file before and after the change.
type DiffFacts struct {
	Path  string `json:"path"`
	Hunks []Hunk `json:"hunks"`
	// More counts the lines of the hunks left out past the size limit.
	More int `json:"more,omitzero"`
}

// Hunk is one changed region of a file with up to three lines of context
// around it. A range starts at its first line, from 1; an empty range
// starts at the line before it. Lines keep the hunk's first lines when
// the diff was cut.
type Hunk struct {
	OldStart int `json:"old_start"`
	OldLines int `json:"old_lines"`
	NewStart int `json:"new_start"`
	NewLines int `json:"new_lines"`
	// Section is the nearest line above the hunk that starts at the
	// margin, often the signature of the function that holds it.
	Section string `json:"section,omitzero"`
	// Lines start with ' ' for context, '-' when removed, or '+' when
	// added, and have no newline.
	Lines []string `json:"lines"`
}

// ReadFacts describe the lines read_file returned, numbered from 1; End
// is zero when the range starts past the end of the file.
type ReadFacts struct {
	Path  string `json:"path"`
	Start int    `json:"start"`
	End   int    `json:"end"`
	Total int    `json:"total"`
}

// SearchFacts describe the results of glob_files or grep_files.
type SearchFacts struct {
	Matches int `json:"matches"`
	Files   int `json:"files"`
	// Limited is set when the search stopped at its limit.
	Limited bool `json:"limited,omitzero"`
}

// SubagentFacts describe the child session of a subagent call. Status is
// the child's turn status, empty when the call ended before it was known.
type SubagentFacts struct {
	Child   string `json:"child"`
	Machine string `json:"machine,omitzero"`
	Status  string `json:"status,omitzero"`
}

// Plan is the work a session set out to do, as its last plan call wrote
// it: a short title, what done looks like, and the steps in order.
type Plan struct {
	Title string `json:"title"`
	Goal  string `json:"goal,omitzero"`
	Steps []Step `json:"steps"`
}

// Step is one step of a plan; Status is StepPending, StepInProgress, or
// StepDone.
type Step struct {
	Text   string `json:"text"`
	Status string `json:"status"`
}

// Step statuses.
const (
	StepPending    = "pending"
	StepInProgress = "in_progress"
	StepDone       = "done"
)

// Progress counts the done steps of p and names the step in progress, or
// else the first pending one.
func (p *Plan) Progress() (done, total int, current string) {
	for _, step := range p.Steps {
		switch {
		case step.Status == StepDone:
			done++
		case step.Status == StepInProgress:
			current = step.Text
		case current == "":
			current = step.Text
		}
	}
	return done, len(p.Steps), current
}

// Label describes a session in a few words, written by a routine that
// reads its log: a title, what the session is for, what happened so far,
// and what is left. People may replace the title and the description
// (see Meta), never the summary.
type Label struct {
	Timeline []Milestone `json:"timeline,omitzero"`
	Through  uint64      `json:"through,omitzero"`
	Title    string      `json:"title"`
	// Description says what the session is for, in a sentence or two.
	Description string `json:"description,omitzero"`
	Summary     string `json:"summary"`
	// briefing previews the latest meaningful result and remaining work.
	Briefing string `json:"briefing,omitzero"`
	// State is one of LabelWorking, LabelWaiting, LabelDone, LabelBlocked.
	State string `json:"state"`
	// Next says what is left to do, empty when nothing is.
	Next string `json:"next,omitzero"`
}

// Label states.
const (
	LabelWorking = "working"
	LabelWaiting = "waiting"
	LabelDone    = "done"
	LabelBlocked = "blocked"
)

// Approval asks for a decision on one tool call.
type Approval struct {
	Required   bool   `json:"required,omitzero"`
	Delegation string `json:"delegation,omitzero"`
	ID         string `json:"id"`
	CallID     string `json:"call_id"`
	Tool       string `json:"tool"`
	Effect     string `json:"effect"`
}

// Decision answers an approval.
type Decision struct {
	Approval string `json:"approval"`
	Approved bool   `json:"approved"`
	Reason   string `json:"reason,omitzero"`
}

// Question asks the reader one to four questions on behalf of an ask
// tool call; the turn waits for an answer.
type Question struct {
	ID        string  `json:"id"`
	CallID    string  `json:"call_id"`
	Questions []Query `json:"questions"`
}

// Query is one question with the options the model offers. The reader
// may always answer in their own words.
type Query struct {
	Question string   `json:"question"`
	Hint     string   `json:"hint,omitzero"`
	Options  []Option `json:"options"`
	// Multiple allows more than one option.
	Multiple bool `json:"multiple,omitzero"`
}

// Option is one answer the model offers.
type Option struct {
	Title       string `json:"title"`
	Description string `json:"description,omitzero"`
	// Recommended marks the model's explicit suggestion; it never
	// preselects an answer.
	Recommended bool `json:"recommended,omitzero"`
}

// Answer answers a question. Answers holds one reply per query; an answer
// without replies withdraws the question and gives the reason.
type Answer struct {
	Question string  `json:"question"`
	Answers  []Reply `json:"answers,omitzero"`
	Reason   string  `json:"reason,omitzero"`
}

// Reply answers one query with the indexes of the chosen options and
// free text, either of which may be empty.
type Reply struct {
	Options []int  `json:"options,omitzero"`
	Text    string `json:"text,omitzero"`
}

// TurnEndReason identifies a terminal failure that needs specific recovery.
type TurnEndReason string

// ReasonCompaction marks failed compaction with preserved history.
const ReasonCompaction TurnEndReason = "compaction"

// TurnEnd closes a turn.
type TurnEnd struct {
	Reason TurnEndReason `json:"reason,omitzero"`
	ID     string        `json:"id"`
	Status string        `json:"status"`
	Error  string        `json:"error,omitzero"`
	Usage  llm.Usage     `json:"usage"`
}

// Compact replaces the messages before Start with Summary or Replay in the model's
// context. The messages stay in the log. Call covers the compaction operation,
// including all attempts, reported usage, and backoffs. Token counts estimate
// context before and after; older logs have none of these diagnostics.
type Compact struct {
	Replay       *llm.Replay `json:"replay,omitzero"`
	Summary      string      `json:"summary"`
	Start        int         `json:"start"`
	Call         *ModelCall  `json:"call,omitzero"`
	BeforeTokens int         `json:"before_tokens,omitzero"`
	AfterTokens  int         `json:"after_tokens,omitzero"`
}

// CompactionProgress describes one transition of the compaction request.
type CompactionProgress struct {
	Implementation string    `json:"implementation,omitzero"`
	Turn           string    `json:"turn"`
	Started        time.Time `json:"started"`
	Attempt        int       `json:"attempt"`
	Phase          string    `json:"phase"`
	RetryAt        time.Time `json:"retry_at,omitzero"`
	Error          string    `json:"error,omitzero"`
}

// Status describes what a running turn is doing.
type Status struct {
	Compaction *CompactionProgress `json:"compaction,omitzero"`
	Activity   string              `json:"activity"`
}

// Text continues the text that the model streams in turn Turn: Delta
// starts at byte Offset of the text of the current model call. The
// assistant message, or the end of the turn, replaces the streamed text.
type Text struct {
	Turn   string `json:"turn"`
	Offset int    `json:"offset"`
	Delta  string `json:"delta"`
}

// Live ends the replay of an attach and carries the in-memory state that
// no persisted event holds. Text is what the current model call streamed
// so far.
type Live struct {
	Status     Status `json:"status"`
	Controller string `json:"controller,omitzero"`
	Text       string `json:"text,omitzero"`
}

// Streamed is the text a client has of the model call that streams: Live
// starts it, Text frames extend it, and the assistant message or the end
// of the turn clears it. Gap is set when a frame was missed; the text then
// stays as it was until it clears.
type Streamed struct {
	Text string
	Gap  bool
}

// Apply folds e into the streamed text and reports whether the text
// changed.
func (s *Streamed) Apply(e Event) bool {
	switch e.Type {
	case TypeText:
		return s.extend(e.Text)
	case TypeLive:
		changed := s.Text != e.Live.Text
		*s = Streamed{Text: e.Live.Text}
		return changed
	case TypeTurnStart, TypeTurnEnd:
		return s.clear()
	case TypeMessage:
		if e.Message.Role == llm.Assistant {
			return s.clear()
		}
	}
	return false
}

func (s *Streamed) clear() bool {
	changed := s.Text != ""
	*s = Streamed{}
	return changed
}

// extend appends the part of t the text lacks; an overlap, as after an
// attach whose live text was ahead of the frames, is skipped.
func (s *Streamed) extend(t *Text) bool {
	end := t.Offset + len(t.Delta)
	switch {
	case s.Gap || end <= len(s.Text):
		return false
	case t.Offset > len(s.Text):
		s.Gap = true
		return false
	}
	s.Text += t.Delta[len(s.Text)-t.Offset:]
	return true
}

// Control names the client that controls the session.
type Control struct {
	Client string `json:"client"`
}

// ChildActivity is a bounded, live-only completion summary, never tool output.
type ChildActivity struct {
	Child   string `json:"child"`
	Machine string `json:"machine"`
	Tool    string `json:"tool"`
	Hint    string `json:"hint,omitzero"`
	Failed  bool   `json:"failed,omitzero"`
}

// FileEdit records an explicit human save, independently of agent turns.
type FileEdit struct {
	Client string    `json:"client"`
	Edit   EditFacts `json:"edit"`
}
