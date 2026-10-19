package server

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/repo"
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
	key, ok := repo.At(path)
	if ok && key != "" && len(s.out) < maxCheckouts {
		s.out = append(s.out, Checkout{Dir: path, Repo: key})
	}
	return ok
}
