package cli

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"

	"github.com/cirocosta/gx/internal/event"
)

const (
	defaultModel  = "gpt-6.1-sol"
	defaultEffort = "low"
	defaultWindow = 128000
)

// paths locates the files gx uses. gx owns State; it only reads Home,
// which it shares with earlier gx versions, and CodexHome.
type paths struct {
	State     string
	Home      string
	CodexHome string
	UserHome  string
}

func findPaths(getenv func(string) string) (paths, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return paths{}, err
	}
	p := paths{
		State:     getenv("GX_STATE"),
		Home:      getenv("GX_HOME"),
		CodexHome: getenv("CODEX_HOME"),
		UserHome:  home,
	}
	if p.State == "" {
		p.State = filepath.Join(home, ".local", "state", "gx")
	}
	if p.Home == "" {
		p.Home = filepath.Join(home, ".gx")
	}
	if p.CodexHome == "" {
		p.CodexHome = filepath.Join(home, ".codex")
	}
	return p, os.MkdirAll(p.State, 0o700)
}

func (p paths) socket() string   { return filepath.Join(p.State, "gx.sock") }
func (p paths) lock() string     { return filepath.Join(p.State, "server.lock") }
func (p paths) log() string      { return filepath.Join(p.State, "server.log") }
func (p paths) token() string    { return filepath.Join(p.State, "server-token") }
func (p paths) remotes() string  { return filepath.Join(p.State, "remotes.json") }
func (p paths) sessions() string { return filepath.Join(p.State, "sessions") }

// defaults returns the session settings from ~/.gx/settings.json and the
// GX_MODEL and GX_EFFORT variables.
func (p paths) defaults(getenv func(string) string) event.Settings {
	settings := event.Settings{
		Model: defaultModel, Effort: defaultEffort, Permissions: event.FullAccess,
	}
	var file struct {
		Model  string `json:"model"`
		Effort string `json:"effort"`
	}
	if data, err := os.ReadFile(filepath.Join(p.Home, "settings.json")); err == nil {
		_ = json.Unmarshal(data, &file)
	}
	settings.Model = first(getenv("GX_MODEL"), file.Model, settings.Model)
	settings.Effort = first(getenv("GX_EFFORT"), file.Effort, settings.Effort)
	return settings
}

// window returns the context size of model from ~/.gx/models.json.
func (p paths) window(model string) int {
	var models []struct {
		ID            string `json:"id"`
		ContextTokens int    `json:"context_tokens"`
	}
	if data, err := os.ReadFile(filepath.Join(p.Home, "models.json")); err == nil {
		_ = json.Unmarshal(data, &models)
	}
	for _, m := range models {
		if m.ID == model && m.ContextTokens > 0 {
			return m.ContextTokens
		}
	}
	return defaultWindow
}

// serverToken returns the token of remote clients, creating it once.
func (p paths) serverToken() (string, error) {
	data, err := os.ReadFile(p.token())
	if err == nil {
		return strings.TrimSpace(string(data)), nil
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return "", err
	}
	token := randomHex(32)
	return token, os.WriteFile(p.token(), []byte(token+"\n"), 0o600)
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

func (p paths) saveRemotes(file remoteFile) error {
	data, err := json.MarshalIndent(file, "", "  ")
	if err != nil {
		return err
	}
	temp := p.remotes() + ".tmp"
	if err := os.WriteFile(temp, append(data, '\n'), 0o600); err != nil {
		return err
	}
	return os.Rename(temp, p.remotes())
}

func randomHex(n int) string {
	b := make([]byte, n)
	_, _ = rand.Read(b)
	return hex.EncodeToString(b)
}

func first(values ...string) string {
	for _, v := range values {
		if v != "" {
			return v
		}
	}
	return ""
}
