package event

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"regexp"
	"slices"
	"strings"
	"time"
	"unicode/utf8"
)

// TypeBugReport records a durable request and its investigation/publication progress.
const TypeBugReport = "bug.report"

var evIssueURL = regexp.MustCompile(`^https://github\.com/cirocosta/ev/issues/[1-9][0-9]*$`)

// BugRequest is the model's description, kept private in the session journal.
type BugRequest struct {
	Summary  string `json:"summary"`
	Expected string `json:"expected"`
	Actual   string `json:"actual"`
	Details  string `json:"details,omitzero"`
}

// Check bounds a report before it can enter the queue.
func (r BugRequest) Check() error {
	for _, s := range []string{r.Summary, r.Expected, r.Actual} {
		if strings.TrimSpace(s) == "" || len(s) > 4096 || !utf8.ValidString(s) {
			return errors.New(
				"summary, expected, and actual must each contain 1 to 4096 UTF-8 bytes",
			)
		}
	}
	if len(r.Summary) > 200 || len(r.Details) > 4096 || !utf8.ValidString(r.Details) {
		return errors.New("summary must fit 200 UTF-8 bytes and details 4096 UTF-8 bytes")
	}
	return nil
}

// BugReportID binds repeated descriptions to their originating session.
func BugReportID(session string, r BugRequest) string {
	r.Summary = strings.TrimSpace(r.Summary)
	r.Expected = strings.TrimSpace(r.Expected)
	r.Actual = strings.TrimSpace(r.Actual)
	r.Details = strings.TrimSpace(r.Details)
	data, _ := json.Marshal(r)
	sum := sha256.Sum256(append([]byte("ev bug report\x00"+session+"\x00"), data...))
	return hex.EncodeToString(sum[:16])
}

// BugEvidence cites an exact bounded excerpt of a supplied source event.
type BugEvidence struct {
	Seq   uint64 `json:"seq"`
	Quote string `json:"quote"`
}

// BugFinding is a bounded diagnosis, never a claim of live reproduction.
type BugFinding struct {
	Duplicate   int           `json:"duplicate"`
	Disposition string        `json:"disposition"`
	Title       string        `json:"title"`
	Summary     string        `json:"summary"`
	Expected    string        `json:"expected"`
	Actual      string        `json:"actual"`
	Notes       string        `json:"notes"`
	Evidence    []BugEvidence `json:"evidence"`
}

// Check validates a finding's shape; the host separately validates source citations.
func (f BugFinding) Check() error {
	if f.Disposition != "report" && f.Disposition != "dismiss" && f.Disposition != "duplicate" {
		return errors.New("finding disposition must be report, duplicate, or dismiss")
	}
	if err := f.checkText(); err != nil {
		return err
	}
	if f.Disposition == "report" &&
		(strings.TrimSpace(f.Title) == "" || strings.TrimSpace(f.Expected) == "" || strings.TrimSpace(f.Actual) == "" || len(f.Evidence) == 0) {
		return errors.New("a report needs a title, expected/actual behavior, and source evidence")
	}
	if (f.Disposition == "duplicate") != (f.Duplicate > 0) {
		return errors.New("only duplicate findings need an existing issue number")
	}
	return checkBugEvidence(f.Evidence)
}

func (f BugFinding) checkText() error {
	if strings.TrimSpace(f.Summary) == "" {
		return errors.New("finding summary is missing")
	}
	for _, field := range []struct {
		text  string
		limit int
	}{{f.Summary, 2000}, {f.Notes, 3000}, {f.Title, 150}, {f.Expected, 2000}, {f.Actual, 2000}} {
		if len(field.text) > field.limit || !utf8.ValidString(field.text) {
			return errors.New("finding text exceeds its UTF-8 limit")
		}
	}
	return nil
}

func checkBugEvidence(evidence []BugEvidence) error {
	if len(evidence) > 6 {
		return errors.New("a finding permits at most six evidence excerpts")
	}
	for _, e := range evidence {
		if e.Seq == 0 || strings.TrimSpace(e.Quote) == "" || len(e.Quote) > 300 {
			return errors.New(
				"evidence needs a source sequence and a quote of at most 300 UTF-8 bytes",
			)
		}
	}
	return nil
}

// BugIssueCandidate is bounded public duplicate context from the fixed repository.
type BugIssueCandidate struct {
	Number int    `json:"number"`
	Title  string `json:"title"`
	Body   string `json:"body"`
}

// BugReport is folded queue state. Findings remain private until publication.
type BugReport struct {
	Build    string      `json:"build"`
	ID       string      `json:"id"`
	Request  BugRequest  `json:"request"`
	Settings Settings    `json:"settings"`
	Turn     string      `json:"turn"`
	Call     string      `json:"call"`
	Through  uint64      `json:"through"`
	Created  time.Time   `json:"created"`
	Phase    string      `json:"phase"`
	Finding  *BugFinding `json:"finding,omitzero"`
	URL      string      `json:"url,omitzero"`
	Error    string      `json:"error,omitzero"`
}

// BugReportChange carries one queue transition.
type BugReportChange struct {
	Build    string      `json:"build,omitzero"`
	Action   string      `json:"action"`
	ID       string      `json:"id"`
	Request  *BugRequest `json:"request,omitzero"`
	Settings *Settings   `json:"settings,omitzero"`
	Turn     string      `json:"turn,omitzero"`
	Call     string      `json:"call,omitzero"`
	Through  uint64      `json:"through,omitzero"`
	Finding  *BugFinding `json:"finding,omitzero"`
	URL      string      `json:"url,omitzero"`
	Error    string      `json:"error,omitzero"`
}

// BugStatus is the public tool result, without private descriptions or draft text.
type BugStatus struct {
	ReportID      string `json:"report_id"`
	Status        string `json:"status"`
	Investigation string `json:"investigation"`
	IssueURL      string `json:"issue_url,omitzero"`
	Error         string `json:"error,omitzero"`
}

// Pending reports whether background work may still finish this request.
func (r BugReport) Pending() bool { return r.Phase != "submitted" && r.Phase != "dismissed" }

// Status describes current progress while retaining the underlying retry phase.
func (r BugReport) Status() BugStatus {
	status := r.Phase
	if r.Error != "" && status != "publishing" {
		status = "failed"
	}
	return BugStatus{
		ReportID:      r.ID,
		Status:        status,
		Investigation: r.ID,
		IssueURL:      r.URL,
		Error:         r.Error,
	}
}

// BugReport finds a report without granting access to another session.
func (s *State) BugReport(id string) (BugReport, bool) {
	for _, r := range s.BugReports {
		if r.ID == id {
			return r, true
		}
	}
	return BugReport{}, false
}

func (s *State) applyBugReport(e Event) error {
	c := e.BugReport
	if c == nil || !ValidID(c.ID) {
		return errors.New("bug report change needs a valid ID")
	}
	if c.Action == "queue" {
		return s.queueBugReport(e)
	}
	i := slices.IndexFunc(s.BugReports, func(r BugReport) bool { return r.ID == c.ID })
	if i < 0 {
		return errors.New("unknown bug report")
	}
	r := s.BugReports[i]
	if err := changeBugReport(&r, *c); err != nil {
		return err
	}
	s.BugReports = slices.Clone(s.BugReports)
	s.BugReports[i] = r
	return nil
}

func (s *State) queueBugReport(e Event) error {
	c := e.BugReport
	if c.Request == nil || c.Settings == nil || c.Turn != s.Turn || s.Turn == "" || c.Call == "" ||
		c.Through != s.LastSeq ||
		c.ID != BugReportID(s.Session.ID, *c.Request) {
		return errors.New("bug report must bind the current session turn and boundary")
	}
	if err := c.Request.Check(); err != nil {
		return err
	}
	if _, found := s.BugReport(c.ID); found {
		return errors.New("bug report is already queued")
	}
	if len(s.BugReports) >= 32 {
		return errors.New("this session reached its 32 bug-report limit")
	}
	for _, r := range s.BugReports {
		if r.Pending() {
			return errors.New(
				"this session already has a pending bug report; check its status first",
			)
		}
	}
	s.BugReports = append(
		slices.Clone(s.BugReports),
		BugReport{
			ID:       c.ID,
			Request:  *c.Request,
			Settings: *c.Settings,
			Turn:     c.Turn,
			Call:     c.Call,
			Through:  c.Through,
			Created:  e.Time,
			Phase:    "queued",
			Build:    c.Build,
		},
	)
	return nil
}

func changeBugReport(r *BugReport, c BugReportChange) error {
	switch c.Action {
	case "ready", "dismissed":
		return acceptBugFinding(r, c)
	case "publishing":
		if r.Phase != "ready" {
			return errors.New("only a ready report can begin publication")
		}
		r.Phase = "publishing"
		r.Error = ""
	case "submitted":
		if r.Phase != "publishing" ||
			!evIssueURL.MatchString(c.URL) {
			return errors.New("submission needs a publishing report and an ev issue URL")
		}
		r.Phase = "submitted"
		r.URL = c.URL
		r.Error = ""
	case "error":
		if !r.Pending() || strings.TrimSpace(c.Error) == "" || len(c.Error) > 500 {
			return errors.New("failure needs a pending report and a bounded error")
		}
		r.Error = c.Error
	default:
		return errors.New("unknown bug report transition")
	}
	return nil
}

func acceptBugFinding(r *BugReport, c BugReportChange) error {
	if r.Phase != "queued" || c.Finding == nil {
		return errors.New("only a queued report can accept a finding")
	}
	if err := c.Finding.Check(); err != nil {
		return err
	}
	if (c.Action == "ready") != (c.Finding.Disposition != "dismiss") {
		return errors.New("finding disposition does not match its transition")
	}
	r.Finding = c.Finding
	r.Phase = c.Action
	r.Error = ""
	return nil
}
