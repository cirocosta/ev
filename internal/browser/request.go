// Package browser runs an isolated, lazy browser for one ev session.
package browser

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"slices"
	"strings"
)

// Request is the bounded browser action surface, not arbitrary daemon commands.
type Request struct {
	Action      string  `json:"action"`
	URL         string  `json:"url,omitempty"`
	Selector    string  `json:"selector,omitempty"`
	Text        *string `json:"text,omitempty"`
	Direction   string  `json:"direction,omitempty"`
	Amount      int     `json:"amount,omitempty"`
	Tab         string  `json:"tab,omitempty"`
	Width       int     `json:"width,omitempty"`
	Height      int     `json:"height,omitempty"`
	Snapshot    *bool   `json:"snapshot,omitempty"`
	Interactive bool    `json:"interactive,omitempty"`
	TimeoutMS   int     `json:"timeout_ms,omitempty"`
}

type action struct {
	wire     string
	fields   string
	required string
	effect   bool
	observe  bool
}

var actions = map[string]action{
	"open":       {"navigate", "url snapshot", "url", true, true},
	"snapshot":   {"snapshot", "selector interactive", "", false, false},
	"click":      {"click", "selector snapshot", "selector", true, true},
	"fill":       {"fill", "selector text snapshot", "selector text", true, false},
	"select":     {"select", "selector text snapshot", "selector text", true, false},
	"press":      {"press", "text snapshot", "text", true, true},
	"scroll":     {"scroll", "selector direction amount snapshot", "direction", true, false},
	"wait":       {"wait", "selector text url timeout_ms snapshot", "", false, false},
	"read":       {"gettext", "selector", "", false, false},
	"screenshot": {"screenshot", "", "", false, false},
	"tabs":       {"tab_list", "", "", false, false},
	"tab_new":    {"tab_new", "url snapshot", "url", true, true},
	"tab_switch": {"tab_switch", "tab snapshot", "tab", true, true},
	"tab_close":  {"tab_close", "tab", "tab", true, false},
	"viewport":   {"viewport", "width height snapshot", "width height", true, false},
	"back":       {"back", "snapshot", "", true, true},
	"forward":    {"forward", "snapshot", "", true, true},
	"reload":     {"reload", "snapshot", "", true, true},
	"console":    {"console", "", "", false, false},
	"errors":     {"errors", "", "", false, false},
	"close":      {"close", "", "", true, false},
}

// Parse rejects unknown or irrelevant arguments before starting a process.
func Parse(data json.RawMessage) (Request, error) {
	var r Request
	if len(data) > 16<<10 {
		return r, errors.New("browser arguments exceed 16 KiB; send less text")
	}
	if err := json.Unmarshal(data, &r); err != nil {
		return r, fmt.Errorf("invalid browser arguments: %w", err)
	}
	a, ok := actions[r.Action]
	if !ok {
		return r, fmt.Errorf("unknown browser action %q; use open to begin", r.Action)
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(data, &fields); err != nil {
		return r, err
	}
	if err := checkFields(r.Action, a, fields); err != nil {
		return r, err
	}
	return r, r.validate()
}

func checkFields(name string, a action, fields map[string]json.RawMessage) error {
	allowed := strings.Fields("action " + a.fields)
	for key, value := range fields {
		if !slices.Contains(allowed, key) || string(value) == "null" {
			return fmt.Errorf("%s does not accept %s=%s; omit it", name, key, value)
		}
	}
	for _, key := range strings.Fields(a.required) {
		if _, ok := fields[key]; !ok {
			return fmt.Errorf("%s requires %s", name, key)
		}
	}
	return nil
}

func (r Request) validate() error {
	if r.URL != "" {
		if err := checkURL(r.URL, r.Action == "wait"); err != nil {
			return err
		}
	}
	if r.Action == "open" || r.Action == "tab_new" {
		return checkURL(r.URL, false)
	}
	if r.Action == "wait" {
		return r.checkWait()
	}
	return r.checkInteraction()
}

func checkURL(raw string, pattern bool) error {
	if pattern && strings.HasPrefix(raw, "**/") {
		return nil
	}
	u, err := url.Parse(raw)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Hostname() == "" {
		return errors.New("use an absolute http:// or https:// URL (localhost is supported)")
	}
	return nil
}

func (r Request) checkWait() error {
	if strings.HasPrefix(strings.TrimSpace(r.Selector), "@") {
		return errors.New(
			"wait needs a CSS selector, not a snapshot @ref; use text or url to wait for page state",
		)
	}
	conditions := 0
	for _, present := range []bool{r.Selector != "", r.Text != nil && *r.Text != "", r.URL != ""} {
		if present {
			conditions++
		}
	}
	if conditions != 1 {
		return errors.New(
			"wait requires exactly one of selector, text, or url; prefer a specific page condition",
		)
	}
	if r.TimeoutMS < 0 || r.TimeoutMS > 30000 {
		return errors.New("timeout_ms must be between 1 and 30000, or omitted for 10000")
	}
	return nil
}

func (r Request) checkInteraction() error {
	switch r.Action {
	case "click", "fill", "select":
		if strings.TrimSpace(r.Selector) == "" {
			return errors.New("selector must be a snapshot @ref or CSS selector")
		}
	case "press":
		if r.Text == nil || strings.TrimSpace(*r.Text) == "" {
			return errors.New("press requires text naming a key, such as Enter or Control+a")
		}
	case "scroll":
		return r.checkScroll()
	case "viewport":
		return r.checkViewport()
	case "tab_switch", "tab_close":
		if strings.TrimSpace(r.Tab) == "" {
			return errors.New("tab requires an id from tabs")
		}
	}
	return nil
}

func (r Request) checkViewport() error {
	if r.Width < 240 || r.Width > 2560 || r.Height < 240 || r.Height > 2560 {
		return errors.New("viewport width and height must be between 240 and 2560")
	}
	return nil
}

func (r Request) checkScroll() error {
	if !slices.Contains([]string{"up", "down", "left", "right"}, r.Direction) || r.Amount < 0 ||
		r.Amount > 10000 {
		return errors.New(
			"scroll requires direction up/down/left/right and amount between 1 and 10000 (default 600)",
		)
	}
	return nil
}

// Effect describes actions that need the session's effect approval.
func (r Request) Effect() string {
	if !actions[r.Action].effect {
		return ""
	}
	target := strings.Join([]string{r.URL, r.Selector, r.Tab}, " ")
	return strings.TrimSpace("browser " + r.Action + " " + strings.TrimSpace(target))
}

func (r Request) observe() bool {
	if r.Snapshot != nil {
		return *r.Snapshot
	}
	return actions[r.Action].observe
}

func (r Request) command() map[string]any {
	cmd := map[string]any{"action": actions[r.Action].wire}
	set := func(key, value string) {
		if value != "" {
			cmd[key] = value
		}
	}
	set("url", r.URL)
	set("selector", r.Selector)
	set("direction", r.Direction)
	set("tabId", r.Tab)
	if r.Text != nil {
		key := map[string]string{"fill": "value", "select": "values", "press": "key"}[r.Action]
		if key == "" {
			key = "text"
		}
		cmd[key] = *r.Text
	}
	r.commandOptions(cmd)
	return cmd
}

func (r Request) commandOptions(cmd map[string]any) {
	switch r.Action {
	case "open":
		cmd["waitUntil"] = "domcontentloaded"
	case "snapshot":
		// compact mode drops static page text, including test results and errors.
		cmd["compact"], cmd["maxDepth"], cmd["interactive"] = false, 8, r.Interactive
	case "read":
		if r.Selector == "" {
			cmd["selector"] = "body"
		}
	case "wait":
		timeout := r.TimeoutMS
		if timeout == 0 {
			timeout = 10000
		}
		cmd["timeout"] = timeout
	case "scroll":
		amount := r.Amount
		if amount == 0 {
			amount = 600
		}
		cmd["amount"] = amount
	case "viewport":
		cmd["width"], cmd["height"], cmd["deviceScaleFactor"] = r.Width, r.Height, 1
	}
}
