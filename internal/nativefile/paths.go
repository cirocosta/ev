package nativefile

import (
	"bytes"
	"context"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

// MaxPaths bounds a workspace's file list: enough for a picker to find
// any file of an ordinary repository by name.
const MaxPaths = 50000

// Paths lists a workspace's files for a picker, relative to it.
type Paths struct {
	Files     []string `json:"files"`
	Truncated bool     `json:"truncated"`
}

// AllPaths lists the files under root: the files Git tracks or would add
// (ignored ones left out) in a repository, otherwise a walk that skips
// hidden directories. Both stop at MaxPaths.
func AllPaths(root string) (Paths, error) {
	if paths, ok := gitPaths(root); ok {
		return paths, nil
	}
	return walkPaths(root)
}

func gitPaths(root string) (Paths, bool) {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, "git", "-C", root,
		"-c", "core.fsmonitor=false",
		"ls-files", "-z", "--cached", "--others", "--exclude-standard")
	cmd.Env = scrubbedEnv()
	out, err := cmd.Output()
	if err != nil {
		return Paths{}, false
	}
	var paths Paths
	seen := make(map[string]bool)
	for raw := range bytes.SplitSeq(out, []byte{0}) {
		if len(raw) == 0 || seen[string(raw)] {
			continue
		}
		if len(paths.Files) == MaxPaths {
			paths.Truncated = true
			break
		}
		name := string(raw)
		seen[name] = true
		paths.Files = append(paths.Files, name)
	}
	return paths, true
}

func walkPaths(root string) (Paths, error) {
	var paths Paths
	err := filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
		if err != nil {
			// an unreadable directory leaves the rest listable.
			return fs.SkipDir
		}
		if path == root {
			return nil
		}
		if d.IsDir() {
			return skipHidden(d.Name())
		}
		return paths.add(root, path, d)
	})
	return paths, err
}

func skipHidden(name string) error {
	if strings.HasPrefix(name, ".") || name == "node_modules" {
		return fs.SkipDir
	}
	return nil
}

func (p *Paths) add(root, path string, d fs.DirEntry) error {
	if !d.Type().IsRegular() {
		return nil
	}
	if len(p.Files) == MaxPaths {
		p.Truncated = true
		return fs.SkipAll
	}
	if rel, err := filepath.Rel(root, path); err == nil {
		p.Files = append(p.Files, filepath.ToSlash(rel))
	}
	return nil
}

// scrubbedEnv keeps Git from reading a caller's repository variables.
func scrubbedEnv() []string {
	var env []string
	for _, e := range os.Environ() {
		if !strings.HasPrefix(e, "GIT_") {
			env = append(env, e)
		}
	}
	return env
}
