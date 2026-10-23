package cli

import (
	"flag"
	"fmt"
	"strings"

	"github.com/cirocosta/ev/internal/session"
)

type sessionSelection struct {
	statuses string
	supplied bool
	topLevel bool
}

func (s *sessionSelection) register(f *flag.FlagSet) {
	f.Func("status", "comma-separated literal session statuses", func(value string) error {
		s.statuses, s.supplied = value, true
		return nil
	})
	f.BoolVar(&s.topLevel, "top-level", false, "exclude child sessions")
}

func (s sessionSelection) validate() error {
	if !s.supplied {
		return nil
	}
	for _, status := range strings.Split(s.statuses, ",") {
		switch status {
		case session.StatusIdle,
			session.StatusRunning,
			session.StatusApproval,
			session.StatusQuestion,
			session.StatusClosed,
			"provisioning":
		default:
			return invalidSelection(s.statuses)
		}
	}
	return nil
}

func (s sessionSelection) filter(rows []row) []row {
	var selected []row
	for _, r := range rows {
		if s.topLevel && r.Parent != nil {
			continue
		}
		if s.supplied && !s.includes(r.Status) {
			continue
		}
		selected = append(selected, r)
	}
	return selected
}

func (s sessionSelection) includes(status string) bool {
	for _, value := range strings.Split(s.statuses, ",") {
		if value == status {
			return true
		}
	}
	return false
}

func invalidSelection(value string) error {
	return &usageError{
		command: "sessions",
		message: fmt.Sprintf(
			"invalid --status %q; use idle,running,approval,question,closed,provisioning",
			value,
		),
	}
}
