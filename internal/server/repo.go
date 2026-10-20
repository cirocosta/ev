package server

import (
	"context"
	"os/exec"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/repo"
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
// directory once and all of them at the same time. It returns when the
// first remote it used is due to be asked again.
func (r *repos) fill(infos []session.Info) time.Time {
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
	var due time.Time
	for i := range infos {
		if infos[i].Repo == "" {
			entry := r.byDir[infos[i].Cwd]
			infos[i].Repo = entry.repo
			due = earliest(due, entry.at.Add(repoTTL))
		}
	}
	return due
}

// earliest is the earlier of two times, a zero time being none.
func earliest(a, b time.Time) time.Time {
	if a.IsZero() || !b.IsZero() && b.Before(a) {
		return b
	}
	return a
}

// missing lists the directories of infos that are not remembered, or
// were remembered too long ago, once each.
func (r *repos) missing(infos []session.Info) []string {
	r.mu.Lock()
	defer r.mu.Unlock()
	seen := make(map[string]bool)
	var dirs []string
	for _, info := range infos {
		if info.Repo != "" {
			continue
		}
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
	return repo.Normalize(string(out))
}
