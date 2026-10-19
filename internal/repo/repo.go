// Package repo names the repository of a directory by its origin
// remote, reading git's files rather than running git, so that a lookup
// stays cheap enough for every listing and every turn.
package repo

import (
	"bufio"
	"bytes"
	"os"
	"path/filepath"
	"strings"
)

// Key is the normalized origin remote of the work tree that holds dir,
// such as github.com/cirocosta/ev, or empty when dir is in no work tree
// or its repository has no origin.
func Key(dir string) string {
	for dir != "" {
		if key, ok := At(dir); ok {
			return key
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			break
		}
		dir = parent
	}
	return ""
}

// At reports whether path is a git work tree and its normalized origin
// remote, empty without one. A linked work tree's .git file points into
// the main repository, whose config holds the remotes.
func At(path string) (string, bool) {
	gitDir := filepath.Join(path, ".git")
	info, err := os.Stat(gitDir)
	if err != nil {
		return "", false
	}
	if !info.IsDir() {
		gitDir = linkedGitDir(path, gitDir)
		if gitDir == "" {
			return "", true
		}
	}
	config, err := os.ReadFile(filepath.Join(gitDir, "config"))
	if err != nil {
		return "", true
	}
	return Normalize(originURL(config)), true
}

// linkedGitDir follows a .git file, "gitdir: <dir>", to the common
// directory of the repository; empty when it cannot.
func linkedGitDir(worktree, file string) string {
	b, err := os.ReadFile(file)
	if err != nil {
		return ""
	}
	dir, ok := strings.CutPrefix(strings.TrimSpace(string(b)), "gitdir: ")
	if !ok {
		return ""
	}
	if !filepath.IsAbs(dir) {
		dir = filepath.Join(worktree, dir)
	}
	if common, err := os.ReadFile(filepath.Join(dir, "commondir")); err == nil {
		c := strings.TrimSpace(string(common))
		if !filepath.IsAbs(c) {
			c = filepath.Join(dir, c)
		}
		return filepath.Clean(c)
	}
	return dir
}

// originURL finds url in the [remote "origin"] section of a git config.
func originURL(config []byte) string {
	scanner := bufio.NewScanner(bytes.NewReader(config))
	origin := false
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if strings.HasPrefix(line, "[") {
			origin = strings.ReplaceAll(line, " ", "") == `[remote"origin"]`
			continue
		}
		key, value, ok := strings.Cut(line, "=")
		if origin && ok && strings.TrimSpace(key) == "url" {
			return strings.TrimSpace(value)
		}
	}
	return ""
}

// Normalize names a remote by host and path, the same for its ssh and
// https forms: git@github.com:a/b.git and https://github.com/a/b are
// both github.com/a/b.
func Normalize(url string) string {
	u := strings.TrimSuffix(strings.TrimSuffix(strings.TrimSpace(url), "/"), ".git")
	if _, rest, ok := strings.Cut(u, "://"); ok {
		host, path, _ := strings.Cut(rest, "/")
		return joinRemote(host, path)
	}
	// scp-like syntax, [user@]host:path, has no slash before the colon.
	if host, path, ok := strings.Cut(u, ":"); ok && host != "" && !strings.Contains(host, "/") {
		return joinRemote(host, path)
	}
	return u
}

// joinRemote drops the user and port from host and joins it to path.
func joinRemote(host, path string) string {
	if i := strings.LastIndex(host, "@"); i >= 0 {
		host = host[i+1:]
	}
	host, _, _ = strings.Cut(host, ":")
	path = strings.Trim(path, "/")
	if host == "" {
		return "/" + path
	}
	if path == "" {
		return strings.ToLower(host)
	}
	return strings.ToLower(host) + "/" + path
}
