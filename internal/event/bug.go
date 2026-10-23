package event

import portable "github.com/cirocosta/ev/sdk/go/event"

const TypeBugReport = portable.TypeBugReport

type BugRequest = portable.BugRequest
type BugEvidence = portable.BugEvidence
type BugFinding = portable.BugFinding
type BugIssueCandidate = portable.BugIssueCandidate
type BugReport = portable.BugReport
type BugReportChange = portable.BugReportChange
type BugStatus = portable.BugStatus

func BugReportID(session string, r BugRequest) string {
	return portable.BugReportID(session, r)
}
