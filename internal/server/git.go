package server

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"fmt"
	"os/exec"
	"strconv"
	"strings"
)

// gitStatus describes the work tree at dir. GIT_OPTIONAL_LOCKS=0 in env
// keeps git from writing the index, so the probe stays read-only.
func gitStatus(ctx context.Context, dir string, env []string) (*Git, error) {
	cmd := exec.CommandContext(ctx, "git", "-C", dir, "status", "--porcelain=v2", "--branch")
	cmd.Env = env
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	out, err := cmd.Output()
	if err != nil {
		if ctx.Err() != nil {
			return nil, errors.New("git status timed out")
		}
		return nil, gitError(stderr.String(), err)
	}
	return parseStatus(out)
}

// gitError keeps the first line of git's complaint, such as "not a git
// repository".
func gitError(stderr string, err error) error {
	line, _, _ := strings.Cut(strings.TrimSpace(stderr), "\n")
	line = strings.TrimPrefix(line, "fatal: ")
	// "not a git repository (or any of the parent directories): .git"
	line, _, _ = strings.Cut(line, " (")
	if line == "" {
		return fmt.Errorf("git status: %w", err)
	}
	return errors.New(line)
}

// parseStatus reads the output of git status --porcelain=v2 --branch.
func parseStatus(b []byte) (*Git, error) {
	git := &Git{}
	scanner := bufio.NewScanner(bytes.NewReader(b))
	scanner.Buffer(nil, 1<<20)
	for scanner.Scan() {
		line := scanner.Text()
		header, ok := strings.CutPrefix(line, "# ")
		if !ok {
			if line != "" {
				git.Dirty++
			}
			continue
		}
		if err := parseBranchHeader(git, header); err != nil {
			return nil, err
		}
	}
	return git, scanner.Err()
}

// parseBranchHeader reads one "# branch.*" line; others are ignored.
func parseBranchHeader(git *Git, header string) error {
	name, value, _ := strings.Cut(header, " ")
	switch name {
	case "branch.head":
		git.Branch = value
	case "branch.upstream":
		git.Upstream = value
	case "branch.ab":
		ahead, behind, ok := strings.Cut(value, " ")
		a, errA := strconv.Atoi(strings.TrimPrefix(ahead, "+"))
		b, errB := strconv.Atoi(strings.TrimPrefix(behind, "-"))
		if !ok || errA != nil || errB != nil {
			return fmt.Errorf("unexpected branch.ab %q", value)
		}
		git.Ahead, git.Behind = a, b
	}
	return nil
}
