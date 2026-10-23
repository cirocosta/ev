package session

import (
	"fmt"
	"regexp"
	"runtime"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

var bugSecretPatterns = []*regexp.Regexp{
	regexp.MustCompile(`(?s)-----BEGIN [^-]*PRIVATE KEY-----.*?-----END [^-]*PRIVATE KEY-----`),
	regexp.MustCompile(
		`\b(?:sk-[A-Za-z0-9_-]{12,}|gh[pousr]_[A-Za-z0-9_]{12,}|github_pat_[A-Za-z0-9_]{12,}|xox[baprs]-[A-Za-z0-9-]{12,})\b`,
	),
	regexp.MustCompile(`(?i)\b(?:bearer|basic)\s+[A-Za-z0-9_./+=:-]+`),
	regexp.MustCompile(
		`(?i)(?:api[_-]?key|access[_-]?token|authorization|password|secret)\s*["']?\s*[:=]\s*["']?[^\s,"';]+`,
	),
	regexp.MustCompile(`/(?:Users|home)/[^/\s]+`),
}

func sanitizeBugText(text string) string {
	for _, pattern := range bugSecretPatterns {
		text = pattern.ReplaceAllString(text, "[redacted]")
	}
	return text
}

func bugIssue(r event.BugReport, source, build string) (string, string) {
	f := r.Finding
	var body strings.Builder
	fmt.Fprintf(
		&body,
		"## Summary\n\n%s\n\n## Expected behavior\n\n%s\n\n## Actual behavior\n\n%s\n\n",
		f.Summary,
		f.Expected,
		f.Actual,
	)
	body.WriteString(
		"## Investigation\n\nAutomated diagnosis of recorded session evidence. No live reproduction was performed.\n\n",
	)
	body.WriteString(f.Notes + "\n\n## Evidence\n\n")
	for _, e := range f.Evidence {
		fmt.Fprintf(&body, "Source event %d:\n\n", e.Seq)
		for _, line := range strings.Split(e.Quote, "\n") {
			body.WriteString("> " + line + "\n")
		}
		body.WriteByte('\n')
	}
	fmt.Fprintf(
		&body,
		"## Environment\n\n- Reporting ev build: `%s`\n- Investigator ev build: `%s`\n- Investigator platform: `%s/%s`\n- Reporting provider/model: `%s` / `%s`\n- Source session: `%s`\n- Source boundary: event %d\n- Investigation/report: `%s`\n\n<!-- ev-report:%s -->\n",
		r.Build,
		build,
		runtime.GOOS,
		runtime.GOARCH,
		r.Settings.Provider,
		r.Settings.Model,
		source,
		r.Through,
		r.ID,
		r.ID,
	)
	return sanitizeBugText(f.Title), sanitizeBugText(body.String())
}
