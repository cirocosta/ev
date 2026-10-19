package server

import (
	"bufio"
	"bytes"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"
)

const (
	// checkoutsFor is how long a scan of the server's directory is
	// reused: checkouts come and go rarely, and /v1/info is polled.
	checkoutsFor = time.Minute
	// maxScanned bounds the directories one scan looks at.
	maxScanned = 4096
	// maxCheckouts bounds the checkouts a host reports.
	maxCheckouts = 64
)

// Checkout is a git work tree in the server's directory, so that a
// client can start a project's session on a machine where no session of
// it ran yet.
type Checkout struct {
	Dir string `json:"dir"`
	// Repo is the normalized origin remote, as sessions report it.
	Repo string `json:"repo"`
}

// checkoutCache reuses a scan for checkoutsFor; concurrent requests wait
// for one scan.
type checkoutCache struct {
	mu   sync.Mutex
	at   time.Time
	last []Checkout
}

func (c *checkoutCache) get(dir string) []Checkout {
	if c == nil || dir == "" {
		return nil
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.last == nil || time.Since(c.at) >= checkoutsFor {
		c.last, c.at = findCheckouts(dir), time.Now()
	}
	return c.last
}

// findCheckouts lists the checkouts with an origin remote at dir, among
// its children, and among their children when a child is not a checkout
// itself, such as ~/dev/claude/ev under ~/dev. It reads files only: no
// git command runs, so the scan stays cheap.
func findCheckouts(dir string) []Checkout {
	s := &scan{out: []Checkout{}}
	s.visit(dir, 0)
	slices.SortFunc(s.out, func(a, b Checkout) int { return strings.Compare(a.Dir, b.Dir) })
	return s.out
}

// scan is one walk of findCheckouts.
type scan struct {
	out     []Checkout
	scanned int
}

func (s *scan) visit(path string, depth int) {
	s.scanned++
	if s.found(path) || depth == 2 {
		return
	}
	entries, err := os.ReadDir(path)
	if err != nil {
		return
	}
	for _, e := range entries {
		if s.scanned >= maxScanned {
			return
		}
		if e.IsDir() && !strings.HasPrefix(e.Name(), ".") {
			s.visit(filepath.Join(path, e.Name()), depth+1)
		}
	}
}

// found reports whether path is a work tree, keeping it when it has an
// origin and there is room.
func (s *scan) found(path string) bool {
	repo, ok := originAt(path)
	if ok && repo != "" && len(s.out) < maxCheckouts {
		s.out = append(s.out, Checkout{Dir: path, Repo: repo})
	}
	return ok
}

// originAt reports whether path is a git work tree and its normalized
// origin remote, empty without one. A linked work tree's .git file
// points into the main repository, whose config holds the remotes.
func originAt(path string) (string, bool) {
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
	return normalizeRemote(originURL(config)), true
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
