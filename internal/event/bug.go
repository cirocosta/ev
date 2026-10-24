package event

import portable "github.com/cirocosta/ev/sdk/go/event"

// TypeBugReport records a durable request and its investigation/publication progress.
const TypeBugReport = portable.TypeBugReport

// BugRequest is the model's description, kept private in the session journal.
type BugRequest = portable.BugRequest

// BugEvidence cites an exact bounded excerpt of a supplied source event.
type BugEvidence = portable.BugEvidence

// BugFinding is a bounded diagnosis, never a claim of live reproduction.
type BugFinding = portable.BugFinding

// BugIssueCandidate is bounded public duplicate context from the fixed repository.
type BugIssueCandidate = portable.BugIssueCandidate

// BugReport is folded queue state. Findings remain private until publication.
type BugReport = portable.BugReport

// BugReportChange carries one queue transition.
type BugReportChange = portable.BugReportChange

// BugStatus is the public tool result, without private descriptions or draft text.
type BugStatus = portable.BugStatus

// BugReportID binds repeated descriptions to their originating session.
func BugReportID(session string, r BugRequest) string {
	return portable.BugReportID(session, r)
}
