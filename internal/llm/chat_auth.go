package llm

import (
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/cirocosta/ev/internal/fsutil"
)

// ChatAuth says where the key of a Chat Completions provider lives: a
// private JSON file in ev's home, {"source": ..., "key": ...}, and an
// environment variable.
type ChatAuth struct {
	// Label names the provider in errors, such as "router".
	Label string
	File  string
	Env   string
}

// Key reads only ev-owned credentials; explicit selections never fall back.
func (a ChatAuth) Key(home string, getenv func(string) string) (string, error) {
	if home == "" {
		return "", fmt.Errorf("missing ev home directory for %s credentials", a.Label)
	}
	data, err := fsutil.ReadPrivate(filepath.Join(home, a.File), maxAuthBytes)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return "", fmt.Errorf("read %s credentials: %w", a.Label, err)
	}
	var record struct {
		Source string `json:"source"`
		Key    string `json:"key"`
	}
	if err == nil {
		if json.Unmarshal(data, &record) != nil {
			return "", fmt.Errorf("invalid %s credentials; fix %s", a.Label, a.File)
		}
	}
	return a.selected(record.Source, record.Key, getenv)
}

func (a ChatAuth) selected(source, saved string, getenv func(string) string) (string, error) {
	switch source {
	case "", "auto":
		if getenv != nil {
			if key := getenv(a.Env); strings.TrimSpace(key) != "" {
				return key, nil
			}
		}
	case "key":
	case "logged-out":
		return "", fmt.Errorf(
			"logged out of %s; update %s to select credentials", a.Label, a.File,
		)
	default:
		return "", fmt.Errorf(
			"invalid %s credential source; use auto, key, or logged-out", a.Label,
		)
	}
	if strings.TrimSpace(saved) != "" {
		return saved, nil
	}
	return "", fmt.Errorf("missing %s key; set %s or save a key in %s", a.Label, a.Env, a.File)
}

// hint tells the user what to do about a rejected request. The message
// may refine a 403: OpenRouter flags prompts and models, not just keys.
func (a ChatAuth) hint(status int, message string) string {
	lower := strings.ToLower(message)
	if status == 403 &&
		(strings.Contains(lower, "moderation") || strings.Contains(lower, "flagged")) {
		return "the request was flagged by moderation; try another model or rephrase the prompt"
	}
	switch {
	case status == 401 || status == 403:
		if a.File == "" {
			return "check the API key"
		}
		return fmt.Sprintf("check the key in %s or %s", a.File, a.Env)
	case status == 402:
		return "add credits to the account, then retry"
	case status == 429:
		return "rate limited; wait, then retry"
	case status >= 500:
		return "the provider failed; retry later"
	}
	return ""
}

// hintFromCode maps a stream (status-less) fault code to a hint, so
// mid-stream rate limits and upstream failures say what to do next.
func (a ChatAuth) hintFromCode(code, message string) string {
	n, err := strconv.Atoi(code)
	if err != nil {
		return ""
	}
	return a.hint(n, message)
}

// ChatBase returns the API prefix of a Chat Completions provider: base,
// or override, which may name only a loopback host so local fixtures
// never receive credentials meant for the real service.
func ChatBase(base, env, override string) (string, error) {
	if override == "" {
		return base, nil
	}
	u, err := url.Parse(override)
	if err != nil {
		return "", fmt.Errorf("invalid %s; use an HTTP loopback API prefix", env)
	}
	ip := net.ParseIP(u.Hostname())
	if (u.Scheme != "http" && u.Scheme != "https") || u.Opaque != "" || u.User != nil ||
		u.RawQuery != "" ||
		u.ForceQuery ||
		strings.Contains(override, "#") ||
		(u.Hostname() != "localhost" && (ip == nil || !ip.IsLoopback())) {
		return "", fmt.Errorf(
			"invalid %s; use an HTTP loopback API prefix without credentials, query, or fragment",
			env,
		)
	}
	u.Path = strings.TrimRight(u.Path, "/")
	u.RawPath = ""
	return u.String(), nil
}
