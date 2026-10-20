//go:build darwin || linux

package nativefile

import (
	"bytes"
	"context"
	"errors"
	"os"
	"os/exec"
	"strings"
	"sync"
	"time"
)

const (
	gitOutputLimit = 1 << 20
	gitBackoff     = 10 * time.Minute
	slowGitLimit   = 1024
)

var (
	gitTimeout     = 2 * time.Second
	errGitOutput   = errors.New("git status exceeds output limit")
	slowGitMu      sync.Mutex
	slowGitFolders = map[string]time.Time{}
)

// gitOutput refuses the entire result rather than decorating from a prefix.
type gitOutput struct{ data bytes.Buffer }

func (b *gitOutput) Write(p []byte) (int, error) {
	if len(p) > gitOutputLimit-b.data.Len() {
		return 0, errGitOutput
	}
	return b.data.Write(p)
}

func decorateGit(dir *os.File, probePath string, entries []FileEntry) {
	statuses := gitStatuses(dir, probePath)
	for i := range entries {
		entries[i].GitStatus = statuses[entries[i].Name]
	}
}

// gitStatuses maps the names in a directory to their working-tree status;
// any failure yields no statuses at all.
func gitStatuses(dir *os.File, probePath string) map[string]string {
	if slowGit(probePath) {
		return nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), gitTimeout)
	defer cancel()
	prefix, err := runGit(ctx, dir, probePath, "rev-parse", "--show-prefix")
	if err != nil {
		return nil
	}
	data, err := runGit(
		ctx,
		dir,
		probePath,
		"status",
		"--porcelain=v1",
		"-z",
		"--no-renames",
		"--ignore-submodules=none",
		"--untracked-files=normal",
		"--",
		".",
	)
	if errors.Is(ctx.Err(), context.DeadlineExceeded) || errors.Is(err, errGitOutput) {
		rememberSlowGit(probePath)
	}
	if err != nil {
		return nil
	}
	statuses, ok := parseGitStatus(data, strings.TrimSuffix(string(prefix), "\n"))
	if !ok {
		return nil
	}
	return statuses
}

// slowGit skips folders whose last probe timed out or overflowed: a huge
// repository costs one slow listing per backoff, not one per click.
func slowGit(probePath string) bool {
	slowGitMu.Lock()
	defer slowGitMu.Unlock()
	until, ok := slowGitFolders[probePath]
	if ok && time.Now().After(until) {
		delete(slowGitFolders, probePath)
		return false
	}
	return ok
}

func rememberSlowGit(probePath string) {
	slowGitMu.Lock()
	defer slowGitMu.Unlock()
	if len(slowGitFolders) >= slowGitLimit {
		clear(slowGitFolders)
	}
	slowGitFolders[probePath] = time.Now().Add(gitBackoff)
}

func runGit(ctx context.Context, dir *os.File, probePath string, args ...string) ([]byte, error) {
	// pathname checks narrow races for best-effort badges; they do not confine git.
	if err := checkGitDirectory(dir, probePath); err != nil {
		return nil, err
	}
	args = append([]string{"-C", probePath, "-c", "core.fsmonitor=false"}, args...)
	cmd := exec.CommandContext(ctx, "git", args...)
	for _, variable := range os.Environ() {
		if !strings.HasPrefix(variable, "GIT_") {
			cmd.Env = append(cmd.Env, variable)
		}
	}
	cmd.Env = append(cmd.Env, "GIT_OPTIONAL_LOCKS=0")
	cmd.WaitDelay = 100 * time.Millisecond
	var out gitOutput
	cmd.Stdout = &out
	runErr := cmd.Run()
	if err := checkGitDirectory(dir, probePath); err != nil {
		return nil, err
	}
	if runErr != nil {
		return nil, runErr
	}
	return out.data.Bytes(), nil
}

func checkGitDirectory(dir *os.File, probePath string) error {
	pinned, err := dir.Stat()
	if err != nil {
		return err
	}
	current, err := os.Stat(probePath)
	if err != nil {
		return err
	}
	if !os.SameFile(pinned, current) {
		return errors.New("git directory changed during probe")
	}
	return nil
}

func parseGitStatus(data []byte, prefix string) (map[string]string, bool) {
	if prefix != "" && (!strings.HasSuffix(prefix, "/") || !safeGitPath(prefix)) {
		return nil, false
	}
	statuses := make(map[string]string)
	for len(data) > 0 {
		end := bytes.IndexByte(data, 0)
		if end < 4 || data[2] != ' ' {
			return nil, false
		}
		record := string(data[:end])
		name, status, ok := gitRecord(record, prefix)
		if !ok {
			return nil, false
		}
		statuses[name] = mergeGitStatus(statuses[name], status)
		data = data[end+1:]
	}
	return statuses, true
}

func gitRecord(record, prefix string) (string, string, bool) {
	status := gitCode(record[:2])
	if status == "" || !safeGitPath(record[3:]) || !strings.HasPrefix(record[3:], prefix) {
		return "", "", false
	}
	path := strings.TrimSuffix(strings.TrimPrefix(record[3:], prefix), "/")
	name, _, _ := strings.Cut(path, "/")
	return name, status, name != ""
}

// porcelain paths are repository-relative; only a final directory slash is allowed.
func safeGitPath(path string) bool {
	path = strings.TrimSuffix(path, "/")
	for _, component := range strings.Split(path, "/") {
		if component == "" || component == "." || component == ".." {
			return false
		}
	}
	return true
}

func gitCode(xy string) string {
	switch xy {
	case "DD", "AU", "UD", "UA", "DU", "AA", "UU":
		return "U"
	case "??":
		return "?"
	case "A ", " A":
		return "A"
	case "D ", " D":
		return "D"
	case "M ", " M", "MM", "AM", "MD", "AD", "AT", "T ", " T", "MT", "TM", "TD", "TT":
		return "M"
	default:
		return ""
	}
}

func mergeGitStatus(old, next string) string {
	if old == "U" || next == "U" {
		return "U"
	}
	if old == "" || old == next {
		return next
	}
	return "M"
}
