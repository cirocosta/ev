package providerconfig

import (
	"errors"
	"fmt"
	"net"
	"net/url"
	"regexp"
	"strings"
	"unicode"

	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

var validID = regexp.MustCompile(`^[a-z][a-z0-9_-]{0,63}$`)

// Validate checks configuration references and security boundaries.
func Validate(c Config) error {
	seen := make(map[string]Connection)
	for _, conn := range c.Connections {
		if err := validateConnection(conn); err != nil {
			return err
		}
		if _, ok := seen[conn.ID]; ok {
			return errors.New("duplicate connection ID")
		}
		seen[conn.ID] = conn
	}
	if !c.Defaults.Work.Enabled {
		return errors.New("work must be enabled")
	}
	for role, assignment := range assignments(&c.Defaults) {
		if err := validateAssignment(role, *assignment, seen); err != nil {
			return fmt.Errorf("%s: %w", role, err)
		}
	}
	return nil
}

func validateConnection(c Connection) error {
	if !validID.MatchString(c.ID) || strings.TrimSpace(c.Name) == "" || len(c.Name) > 256 ||
		hasControl(c.Name) {
		return errors.New("connection needs a valid ID and name")
	}
	known := false
	for _, a := range Adapters() {
		known = known || a.ID == c.Adapter
	}
	if !known {
		return errors.New("unknown adapter")
	}
	if (c.Adapter == "codex" || c.Adapter == "claude") && c.ID != c.Adapter {
		return errors.New("subscription connection ID must equal its adapter")
	}
	return validateEndpointModels(c)
}

func validateEndpointModels(c Connection) error {
	if c.Adapter == "chat" && !safeURL(c.BaseURL) {
		return errors.New(
			"chat requires HTTPS or loopback HTTP without credentials, query, or fragment",
		)
	}
	if c.Adapter != "chat" && c.BaseURL != "" {
		return errors.New("only chat connections accept a base URL")
	}
	for _, m := range c.Models {
		if strings.TrimSpace(m) == "" || len(m) > 512 || hasControl(m) {
			return errors.New("invalid model ID")
		}
	}
	return nil
}

func safeURL(raw string) bool {
	u, err := url.Parse(raw)
	if err != nil {
		return false
	}
	if u.Hostname() == "" || u.Opaque != "" || u.User != nil || u.RawQuery != "" || u.ForceQuery ||
		strings.Contains(raw, "#") {
		return false
	}
	if u.Scheme == "https" {
		return true
	}
	ip := net.ParseIP(u.Hostname())
	return u.Scheme == "http" && (u.Hostname() == "localhost" || (ip != nil && ip.IsLoopback()))
}

func validateAssignment(role string, a Assignment, conns map[string]Connection) error {
	if err := validateOptions(role, a); err != nil {
		return err
	}
	if !a.Enabled && a.Connection == "" {
		return nil
	}
	c, ok := conns[a.Connection]
	if !ok {
		return errors.New("select an existing connection")
	}
	capability := map[string]string{"work": "session", "background": "text", "decisions": "completion-audit", "realtime": "realtime", "dictation": "transcription"}[role]
	if !Supports(c.Adapter, capability) {
		return errors.New("connection does not support this role")
	}
	if c.Adapter == "chat" && strings.TrimSpace(a.Model) == "" {
		return errors.New("chat requires a model")
	}
	return validateAssignmentValues(role, a)
}

func validateAssignmentValues(role string, a Assignment) error {
	if a.Enabled && (role == "background" || role == "decisions") && a.Budget <= 0 {
		return errors.New("enabled role requires a positive budget")
	}
	if a.Budget < 0 {
		return errors.New("budget cannot be negative")
	}
	if role == "realtime" && a.Model != "gpt-live-1-codex" {
		return errors.New("realtime model must be gpt-live-1-codex")
	}
	if role == "dictation" && a.Model != "" {
		return errors.New("dictation does not accept a model")
	}
	if len(a.Model) > 512 || len(a.Effort) > 64 || len(a.Voice) > 128 {
		return errors.New("assignment value is too long")
	}
	return nil
}

func hasControl(s string) bool { return strings.ContainsFunc(s, unicode.IsControl) }

func validateOptions(role string, a Assignment) error {
	if hasControl(a.Model) || hasControl(a.Voice) || hasControl(a.Connection) {
		return errors.New("assignment contains control characters")
	}
	switch a.Effort {
	case "", "minimal", "low", "medium", "high":
	default:
		return errors.New("select minimal, low, medium, or high effort")
	}
	if role == "realtime" && a.Voice != "" {
		if _, err := realtime.ResolveVoice(a.Voice); err != nil {
			return err
		}
	}
	if role == "decisions" && a.Model != "" && a.Model != routine.JevModel {
		return errors.New("unsupported completion audit model")
	}
	return nil
}
