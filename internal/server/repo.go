package server

import (
	"context"
	"os/exec"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/session"
)

const (
	// repoTimeout bounds one git call, so a slow disk cannot stall a
	// listing for long.
	repoTimeout = time.Second
	// repoTTL is how long a directory's remote is remembered; a checkout
	// rarely changes its origin.
	repoTTL = 5 * time.Minute
)

// repos remembers the origin remote of each session directory, so
// clients can group checkouts of one repository across machines.
type repos struct {
	mu    sync.Mutex
	byDir map[string]repoEntry
}

type repoEntry struct {
	repo string
	at   time.Time
}

func newRepos() *repos {
	return &repos{byDir: make(map[string]repoEntry)}
}

// fill sets the Repo of each info, asking git about each unknown
// directory once and all of them at the same time.
func (r *repos) fill(infos []session.Info) {
	missing := r.missing(infos)
	var wg sync.WaitGroup
	found := make([]string, len(missing))
	for i, dir := range missing {
		wg.Go(func() { found[i] = originOf(dir) })
	}
	wg.Wait()
	r.mu.Lock()
	defer r.mu.Unlock()
	now := time.Now()
	for i, dir := range missing {
		r.byDir[dir] = repoEntry{repo: found[i], at: now}
	}
	for i := range infos {
		infos[i].Repo = r.byDir[infos[i].Cwd].repo
	}
}

// missing lists the directories of infos that are not remembered, or
// were remembered too long ago, once each.
func (r *repos) missing(infos []session.Info) []string {
	r.mu.Lock()
	defer r.mu.Unlock()
	seen := make(map[string]bool)
	var dirs []string
	for _, info := range infos {
		entry, ok := r.byDir[info.Cwd]
		if seen[info.Cwd] || ok && time.Since(entry.at) < repoTTL {
			continue
		}
		seen[info.Cwd] = true
		dirs = append(dirs, info.Cwd)
	}
	return dirs
}

// originOf is the normalized origin remote of the checkout at dir, or
// empty when dir is not a git checkout or has no origin.
func originOf(dir string) string {
	if dir == "" {
		return ""
	}
	ctx, cancel := context.WithTimeout(context.Background(), repoTimeout)
	defer cancel()
	out, err := exec.CommandContext(ctx, "git", "-C", dir, "config", "--get", "remote.origin.url").
		Output()
	if err != nil {
		return ""
	}
	return normalizeRemote(string(out))
}

// normalizeRemote names a remote by host and path, the same for its ssh
// and https forms: git@github.com:a/b.git and https://github.com/a/b
// are both github.com/a/b.
func normalizeRemote(url string) string {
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
