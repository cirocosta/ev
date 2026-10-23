package host

import (
	"cmp"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/cirocosta/ev/internal/catalog"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/fsutil"
)

const defaultEffort = "low"

type paths struct {
	State     string
	ConfigDir string
	CodexHome string
	UserHome  string
}

func (p paths) socket() string   { return filepath.Join(p.State, "ev.sock") }
func (p paths) lock() string     { return filepath.Join(p.State, "server.lock") }
func (p paths) token() string    { return filepath.Join(p.State, "server-token") }
func (p paths) sessions() string { return filepath.Join(p.State, "sessions") }

// routines is the migration shape of the old background settings.
// providerconfig owns all effective selections and environment overrides.
type routines struct {
	Off bool `json:"off"`
	// Provider runs native tool-free completions; empty preserves Codex.
	Provider string `json:"provider"`
	// Model runs routines; a cheap one does.
	Model string `json:"model"`
	// Budget limits the runs of all routines in an hour.
	Budget int `json:"budget"`
	// Jev audits finished turns; it is off unless turned on.
	Jev jevSettings `json:"jev"`
}

// jevSettings turn on the completion audits of Jev, which need a
// Typesafe API key, and budget them apart from the other routines.
type jevSettings struct {
	On bool `json:"on"`
	// Budget limits the audits in an hour.
	Budget int `json:"budget"`
}

const (
	defaultRoutineModel  = "gpt-6-luna"
	defaultRoutineBudget = 120
	defaultJevBudget     = 20
)

func (p paths) legacyServices() (event.Settings, routines) {
	var file struct {
		event.Settings
		Routines routines `json:"routines"`
	}
	readJSON(filepath.Join(p.ConfigDir, "settings.json"), &file)
	file.Effort = cmp.Or(file.Effort, defaultEffort)
	file.Permissions = event.FullAccess
	r := file.Routines
	r.Model = cmp.Or(r.Model, defaultRoutineModel)
	if r.Budget <= 0 {
		r.Budget = defaultRoutineBudget
	}
	r.Jev.On = r.Jev.On && !r.Off
	if r.Jev.Budget <= 0 {
		r.Jev.Budget = defaultJevBudget
	}
	return file.Settings, r
}

// tailscale reports whether the server serves the tailnet: true unless
// ~/.ev/settings.json says "tailscale": false.
func (p paths) tailscale() bool {
	var file struct {
		Tailscale *bool `json:"tailscale"`
	}
	readJSON(filepath.Join(p.ConfigDir, "settings.json"), &file)
	return file.Tailscale == nil || *file.Tailscale
}

// annotations reports whether answers carry marks: off unless
// ~/.ev/settings.json says "annotations": true or EV_ANNOTATIONS=on.
func (p paths) annotations(getenv func(string) string) bool {
	var file struct {
		Annotations bool `json:"annotations"`
	}
	readJSON(filepath.Join(p.ConfigDir, "settings.json"), &file)
	return file.Annotations || getenv("EV_ANNOTATIONS") == "on"
}

// memory reports whether sessions keep memory: on unless
// ~/.ev/settings.json says "memory": false or EV_MEMORY=off.
func (p paths) memory(getenv func(string) string) bool {
	var file struct {
		Memory *bool `json:"memory"`
	}
	readJSON(filepath.Join(p.ConfigDir, "settings.json"), &file)
	return (file.Memory == nil || *file.Memory) && getenv("EV_MEMORY") != "off"
}

// readJSON decodes an optional config file into v; a missing or invalid
// file leaves v as it is.
func readJSON(path string, v any) {
	if data, err := os.ReadFile(path); err == nil {
		_ = json.Unmarshal(data, v)
	}
}

// models lists the codex model ids the user keeps in models.json.
func (p paths) models() []string {
	codex, _ := catalog.ByID(codexName)
	var ids []string
	for _, m := range codex.Overrides(p.ConfigDir) {
		ids = append(ids, m.ID)
	}
	return ids
}

func unique(models []string) []string {
	var out []string
	for _, m := range models {
		if m != "" && !slices.Contains(out, m) {
			out = append(out, m)
		}
	}
	return out
}

// contextBudget returns the raw window and compaction threshold of a
// codex model.
func (p paths) contextBudget(model string) (int, int) {
	codex, _ := catalog.ByID(codexName)
	return codex.Budget(p.ConfigDir, model)
}

// serverToken returns the token of remote clients, creating it once.
func (p paths) serverToken(ctx context.Context) (string, error) {
	data, err := os.ReadFile(p.token())
	if err == nil {
		return strings.TrimSpace(string(data)), nil
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return "", err
	}
	b := make([]byte, 32)
	_, _ = rand.Read(b)
	token := hex.EncodeToString(b)
	return token, fsutil.Replace(ctx, p.token(), []byte(token+"\n"))
}
