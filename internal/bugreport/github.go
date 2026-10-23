// Package bugreport publishes bounded investigation findings to ev's fixed issue tracker.
package bugreport

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os/exec"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// GitHub uses the executing server's gh authentication. Command is a test override.
type GitHub struct{ Command string }

var issueURL = regexp.MustCompile(`^https://github\.com/cirocosta/ev/issues/[1-9][0-9]*$`)

// Candidates supplies bounded public issue context for semantic duplicate judgment.
func (g GitHub) Candidates(ctx context.Context, summary string) ([]event.BugIssueCandidate, error) {
	data, err := g.api(
		ctx,
		nil,
		"--method",
		"GET",
		"search/issues",
		"-f",
		"q=repo:cirocosta/ev is:issue "+strconv.Quote(summary),
		"-f",
		"per_page=10",
	)
	if err != nil {
		return nil, err
	}
	var result struct {
		Items *[]struct {
			Number int    `json:"number"`
			Title  string `json:"title"`
			Body   string `json:"body"`
			URL    string `json:"html_url"`
		} `json:"items"`
		Incomplete *bool `json:"incomplete_results"`
	}
	if json.Unmarshal(data, &result) != nil || result.Items == nil || result.Incomplete == nil ||
		*result.Incomplete {
		return nil, errors.New("GitHub issue search was incomplete")
	}
	var candidates []event.BugIssueCandidate
	for _, item := range *result.Items {
		if !issueURL.MatchString(item.URL) || item.Number < 1 {
			return nil, errors.New("GitHub returned an issue outside ev")
		}
		candidates = append(
			candidates,
			event.BugIssueCandidate{
				Number: item.Number,
				Title:  clip(item.Title, 200),
				Body:   clip(item.Body, 2000),
			},
		)
	}
	return candidates, nil
}

type githubIssue struct {
	Body string          `json:"body"`
	URL  string          `json:"html_url"`
	Pull json.RawMessage `json:"pull_request"`
}

// Find reconciles report markers through a complete bounded direct listing.
func (g GitHub) Find(ctx context.Context, id string) (string, error) {
	marker := "<!-- ev-report:" + id + " -->"
	for page := 1; page <= 20; page++ {
		issues, err := g.issuePage(ctx, page)
		if err != nil {
			return "", err
		}
		url, err := findMarker(issues, marker)
		if err != nil || url != "" {
			return url, err
		}
		if len(issues) < 100 {
			return "", nil
		}
	}
	return "", errors.New("GitHub issue listing exceeded its reconciliation limit")
}

func (g GitHub) issuePage(ctx context.Context, page int) ([]*githubIssue, error) {
	data, err := g.api(
		ctx,
		nil,
		"--method",
		"GET",
		"repos/cirocosta/ev/issues",
		"-f",
		"state=all",
		"-f",
		"per_page=100",
		"-f",
		"page="+strconv.Itoa(page),
	)
	if err != nil {
		return nil, err
	}
	var issues []*githubIssue
	if json.Unmarshal(data, &issues) != nil || issues == nil {
		return nil, errors.New("GitHub returned unreadable issues")
	}
	return issues, nil
}

func findMarker(issues []*githubIssue, marker string) (string, error) {
	for _, issue := range issues {
		if issue == nil {
			return "", errors.New("GitHub returned a null issue")
		}
		if len(issue.Pull) == 0 && strings.Contains(issue.Body, marker) {
			if !issueURL.MatchString(issue.URL) {
				return "", errors.New("GitHub returned an issue outside ev")
			}
			return issue.URL, nil
		}
	}
	return "", nil
}

// Create performs exactly one mutation. The caller records publishing first.
func (g GitHub) Create(ctx context.Context, id, title, body string) (string, error) {
	if !event.ValidID(id) || !strings.Contains(body, "<!-- ev-report:"+id+" -->") {
		return "", errors.New("issue must contain its report marker")
	}
	input, err := json.Marshal(map[string]string{"title": title, "body": body})
	if err != nil {
		return "", err
	}
	data, err := g.api(ctx, input, "--method", "POST", "repos/cirocosta/ev/issues", "--input", "-")
	if err != nil {
		return "", err
	}
	var issue struct {
		URL string `json:"html_url"`
	}
	if json.Unmarshal(data, &issue) != nil || !issueURL.MatchString(issue.URL) {
		return "", errors.New("GitHub did not return a valid ev issue URL")
	}
	return issue.URL, nil
}

func (g GitHub) api(ctx context.Context, input []byte, args ...string) ([]byte, error) {
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	command := g.Command
	if command == "" {
		command = "gh"
	}
	argv := append([]string{"api", "--hostname", "github.com"}, args...)
	cmd := exec.CommandContext(ctx, command, argv...)
	cmd.Stdin = bytes.NewReader(input)
	var output limitedOutput
	cmd.Stdout = &output
	if err := cmd.Run(); err != nil {
		return nil, errors.Join(
			errors.New("GitHub request failed; check gh authentication on the executing server"),
			ctx.Err(),
		)
	}
	if output.exceeded {
		return nil, errors.New("GitHub response exceeded 8 MiB")
	}
	return output.Bytes(), nil
}

type limitedOutput struct {
	bytes.Buffer
	exceeded bool
}

func (b *limitedOutput) Write(p []byte) (int, error) {
	if b.Len()+len(p) > 8<<20 {
		b.exceeded = true
		return 0, errors.New("response limit exceeded")
	}
	return b.Buffer.Write(p)
}

func clip(s string, n int) string {
	if len(s) > n {
		return s[:n] + " [truncated]"
	}
	return s
}
