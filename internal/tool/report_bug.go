package tool

import (
	"context"
	"encoding/json"
	"errors"

	"github.com/cirocosta/ev/internal/event"
)

// BugReportInput submits a private description or asks for this session's status.
type BugReportInput struct {
	Action   string `json:"action"`
	ReportID string `json:"report_id"`
	event.BugRequest
}

// BugReporter queues work without running investigation or GitHub I/O in the turn.
type BugReporter func(context.Context, BugReportInput) (event.BugStatus, error)

// Reporting adds the session-bound bug reporting tool.
func (s *Set) Reporting(report BugReporter) *Set {
	if report != nil {
		s.tools = append(s.tools, reportBugTool(report))
	}
	return s
}

func reportBugTool(report BugReporter) Tool {
	return Tool{
		Spec: spec(
			"report_bug",
			"Report a suspected defect in ev itself: errors or unexpected ev behavior, with what you expected and what actually happened. Ordinary failures in the user's project are not ev bugs. Default action report durably queues a bounded background investigation of this session's recorded evidence, then may automatically publish a concise issue to public cirocosta/ev. The investigator does not execute reproduction steps; it distinguishes recorded evidence from unverified claims. Never include secrets or unrelated private content. It returns immediately with report_id; action status with that ID retrieves progress and issue_url. Repeating the same description returns the existing report. One pending report per session. Continue your work after reporting; do not repeatedly report the same error.",
			`{"action":{"type":"string","enum":["report","status"]},"report_id":{"type":"string","description":"Required for status; IDs are bound to this session"},"summary":{"type":"string","maxLength":200,"description":"Required for report; concise ev symptom, at most 200 UTF-8 bytes"},"expected":{"type":"string","description":"Required for report; expected ev behavior, at most 4096 UTF-8 bytes"},"actual":{"type":"string","description":"Required for report; observed ev behavior/error, at most 4096 UTF-8 bytes"},"details":{"type":"string","description":"Optional reproduction context; at most 4096 UTF-8 bytes, no secrets"}}`,
		),
		Effect: func(args json.RawMessage) string {
			var r BugReportInput
			if decode(args, &r) == nil && r.Action == "status" {
				return ""
			}
			return "queue investigation of this session that may publish a public issue in cirocosta/ev"
		},
		ReadKey: func(args json.RawMessage) string {
			var r BugReportInput
			if decode(args, &r) == nil && r.Action == "status" {
				return IndependentRead
			}
			return ""
		},
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			return runBugReport(ctx, report, args)
		},
	}
}

func runBugReport(ctx context.Context, report BugReporter, args json.RawMessage) (Result, error) {
	if len(args) > 16<<10 || !json.Valid(args) {
		return Result{}, errors.New("report_bug needs one JSON object of at most 16 KiB")
	}
	var r BugReportInput
	if err := decode(args, &r); err != nil {
		return Result{}, err
	}
	if err := r.Check(); err != nil {
		return Result{}, err
	}
	status, err := report(ctx, r)
	if err != nil {
		return Result{}, err
	}
	data, err := json.Marshal(status)
	return Result{Text: string(data)}, err
}

// Check validates one action before any queue or status access.
func (r BugReportInput) Check() error {
	switch r.Action {
	case "", "report":
		if r.ReportID != "" {
			return errors.New("report_id belongs to action status")
		}
		return r.BugRequest.Check()
	case "status":
		if !event.ValidID(r.ReportID) || r.Summary != "" || r.Expected != "" || r.Actual != "" ||
			r.Details != "" {
			return errors.New("status requires only action and a report_id from this session")
		}
		return nil
	default:
		return errors.New("report_bug action must be report or status")
	}
}
