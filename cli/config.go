package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"

	"github.com/cirocosta/ev/cli/internal/fsutil"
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

func (p paths) socket() string  { return filepath.Join(p.State, "ev.sock") }
func (p paths) lock() string    { return filepath.Join(p.State, "server.lock") }
func (p paths) log() string     { return filepath.Join(p.State, "server.log") }
func (p paths) remotes() string { return filepath.Join(p.State, "remotes.json") }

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
