package cli

import (
	"cmp"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/fsutil"
)

const (
	defaultModel  = "gpt-6.1-sol"
	defaultEffort = "low"
	defaultWindow = 128000
)

// paths locates the files ev uses. ev owns State. It reads ConfigDir
// (settings, models, AGENTS.md, and a Codex token ev saved there) and
// CodexHome, the Codex CLI login, which it never writes.
type paths struct {
	State     string
	ConfigDir string
	CodexHome string
	UserHome  string
}

func findPaths(getenv func(string) string) (paths, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return paths{}, err
	}
	p := paths{
		State:     getenv("EV_STATE"),
		ConfigDir: getenv("EV_HOME"),
		CodexHome: getenv("CODEX_HOME"),
		UserHome:  home,
	}
	if p.State == "" {
		p.State = filepath.Join(home, ".local", "state", "ev")
	}
	if p.ConfigDir == "" {
		p.ConfigDir = filepath.Join(home, ".ev")
	}
	if p.CodexHome == "" {
		p.CodexHome = filepath.Join(home, ".codex")
	}
	// resolve paths before a detached server changes directories.
	for _, path := range []*string{&p.State, &p.ConfigDir, &p.CodexHome} {
		*path, err = filepath.Abs(*path)
		if err != nil {
			return paths{}, err
		}
	}
	return p, os.MkdirAll(p.State, 0o700)
}

func (p paths) socket() string   { return filepath.Join(p.State, "ev.sock") }
func (p paths) lock() string     { return filepath.Join(p.State, "server.lock") }
func (p paths) log() string      { return filepath.Join(p.State, "server.log") }
func (p paths) token() string    { return filepath.Join(p.State, "server-token") }
func (p paths) remotes() string  { return filepath.Join(p.State, "remotes.json") }
func (p paths) sessions() string { return filepath.Join(p.State, "sessions") }

// defaults returns the session settings from ~/.ev/settings.json and the
// EV_PROVIDER, EV_MODEL, and EV_EFFORT variables. The model of the file
// belongs to the file's provider; an empty model is the provider's
// default.
func (p paths) defaults(getenv func(string) string) event.Settings {
	settings := event.Settings{Effort: defaultEffort, Permissions: event.FullAccess}
	var file struct {
		Provider string `json:"provider"`
		Model    string `json:"model"`
		Effort   string `json:"effort"`
	}
	readJSON(filepath.Join(p.ConfigDir, "settings.json"), &file)
	file.Provider = normalProvider(file.Provider)
	settings.Provider = cmp.Or(normalProvider(getenv("EV_PROVIDER")), file.Provider)
	settings.Model = getenv("EV_MODEL")
	if settings.Model == "" && settings.Provider == file.Provider {
		settings.Model = file.Model
	}
	settings.Effort = cmp.Or(getenv("EV_EFFORT"), file.Effort, settings.Effort)
	return settings
}

// normalProvider names codex as sessions that name no provider do.
func normalProvider(name string) string {
	if name == codexName {
		return ""
	}
	return name
}

// routines are the settings of background routines, from the "routines"
// object of ~/.ev/settings.json and EV_ROUTINES=off.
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
	// KeyFile holds the key as gx keeps it, {"key": "..."}; by default
	// ~/.ev/typesafe-auth.json.
	KeyFile string `json:"key_file"`
}

const (
	defaultRoutineModel  = "gpt-6-luna"
	defaultRoutineBudget = 60
	defaultJevBudget     = 20
)

func (p paths) routines(getenv func(string) string) routines {
	var file struct {
		Routines routines `json:"routines"`
	}
	readJSON(filepath.Join(p.ConfigDir, "settings.json"), &file)
	r := file.Routines
	r.Off = r.Off || getenv("EV_ROUTINES") == "off"
	r.Model = cmp.Or(getenv("EV_ROUTINE_MODEL"), r.Model, defaultRoutineModel)
	if r.Budget <= 0 {
		r.Budget = defaultRoutineBudget
	}
	switch getenv("EV_JEV") {
	case "on":
		r.Jev.On = true
	case "off":
		r.Jev.On = false
	}
	r.Jev.On = r.Jev.On && !r.Off
	if r.Jev.Budget <= 0 {
		r.Jev.Budget = defaultJevBudget
	}
	r.Jev.KeyFile = cmp.Or(r.Jev.KeyFile, filepath.Join(p.ConfigDir, "typesafe-auth.json"))
	return r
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

// models lists the models of ~/.ev/models.json.
func (p paths) models() []string {
	var file []struct {
		ID string `json:"id"`
	}
	readJSON(filepath.Join(p.ConfigDir, "models.json"), &file)
	var models []string
	for _, m := range file {
		models = append(models, m.ID)
	}
	return models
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

// codexWindows are the context windows the Codex model catalog serves
// (models_cache.json of Codex 0.163.0, fetched 2026-10-21). Codex lets a
// request's input use 95% of the window; compaction at 90% stays below
// that, leaving the rest for the answer and the size estimate's error.
var codexWindows = map[string]int{
	"gpt-6.1-sol": 500000,
	"gpt-6-luna":  272000,
}

// contextBudget returns the raw window and compaction threshold. A zero
// threshold keeps the native loop's existing 80%-of-usable policy.
func (p paths) contextBudget(model string) (int, int) {
	window, known := codexWindows[model]
	if !known {
		window = defaultWindow
	}
	var models []struct {
		ID                string `json:"id"`
		ContextTokens     int    `json:"context_tokens"`
		AutoCompactTokens int    `json:"auto_compact_tokens"`
	}
	readJSON(filepath.Join(p.ConfigDir, "models.json"), &models)
	var override int
	for _, m := range models {
		if m.ID != model {
			continue
		}
		if m.ContextTokens > 0 {
			window = m.ContextTokens
		}
		override = m.AutoCompactTokens
		break
	}
	ceiling := (window - min(8192, window/4)) * 80 / 100
	threshold := 0
	if known {
		ceiling = window * 90 / 100
		threshold = ceiling
	}
	if override > 0 {
		threshold = min(override, ceiling)
	}
	return window, threshold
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

// remote is a server this client can use.
type remote struct {
	URL   string `json:"url"`
	Token string `json:"token"`
}

type remoteFile struct {
	Default string            `json:"default,omitzero"`
	Remotes map[string]remote `json:"remotes"`
}

func (p paths) loadRemotes() (remoteFile, error) {
	file := remoteFile{Remotes: make(map[string]remote)}
	data, err := os.ReadFile(p.remotes())
	if errors.Is(err, fs.ErrNotExist) {
		return file, nil
	}
	if err != nil {
		return file, err
	}
	if err := json.Unmarshal(data, &file); err != nil {
		return file, fmt.Errorf("%s: %w", p.remotes(), err)
	}
	if file.Remotes == nil {
		file.Remotes = make(map[string]remote)
	}
	return file, nil
}

func (p paths) saveRemotes(ctx context.Context, file remoteFile) error {
	data, err := json.MarshalIndent(file, "", "  ")
	if err != nil {
		return err
	}
	return fsutil.Replace(ctx, p.remotes(), append(data, '\n'))
}
