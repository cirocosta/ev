package cli

import (
	"errors"
	"fmt"
	"io"
)

type usageError struct{ command, message string }

func (e *usageError) Error() string { return e.message }
func (e *usageError) Unwrap() error { return errUsage }

func commandUsage(command string) string {
	switch command {
	case "sessions":
		return "Usage:\n  ev sessions [--remote NAME] [--project ALIAS] [--status STATUSES] [--top-level]\n\nList sessions (all history by default). --status accepts comma-separated literal\nstatuses: idle,running,approval,question,closed,provisioning. Repeated --status\nuses the last value. --top-level excludes children independently of status.\n"
	case "projects":
		return "Usage:\n  ev projects [--remote NAME]\n  ev projects show ALIAS [--remote NAME]\n\nList configured projects or show one project.\n"
	case "machines":
		return "Usage:\n  ev machines\n\nList discovered machines, server builds and availability.\n"
	default:
		return usage
	}
}

func writeUsageError(out io.Writer, err error) {
	var detail *usageError
	if !errors.As(err, &detail) {
		_, _ = fmt.Fprint(out, usage)
		return
	}
	if detail.message != "" {
		_, _ = fmt.Fprintln(out, "ev:", detail.message)
	}
	_, _ = fmt.Fprint(out, commandUsage(detail.command))
}
