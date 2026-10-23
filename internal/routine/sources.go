package routine

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"strconv"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

const (
	sourceBytes = 8 << 20
	sourcePages = 100
)

// Sources polls external sources with a whole-poll deadline. Archive discovery is supplied by the session manager.
type Sources struct {
	GitHub func(context.Context, ...string) ([]byte, error)
	Client *http.Client
	Getenv func(string) string
}

// Poll reads the configured source without changing remote state.
func (s Sources) Poll(ctx context.Context, job Job) ([]event.WorkflowSource, error) {
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	switch job.Trigger.Kind {
	case "github":
		return s.github(ctx, job.Trigger.Repository)
	case "jira":
		return s.jira(ctx, job.Trigger.JQL)
	}
	return nil, errors.New("unsupported external source")
}

type cappedBuffer struct{ bytes.Buffer }

func (b *cappedBuffer) Write(p []byte) (int, error) {
	if b.Len()+len(p) > sourceBytes {
		return 0, errors.New("GitHub response exceeds 8 MiB")
	}
	return b.Buffer.Write(p)
}

func githubCommand(ctx context.Context, args ...string) ([]byte, error) {
	cmd := exec.CommandContext(ctx, "gh", args...)
	var out cappedBuffer
	cmd.Stdout = &out
	// command diagnostics may contain credentials; only expose a fixed error.
	if err := cmd.Run(); err != nil {
		return nil, errors.New(
			"GitHub poll failed; install gh and authenticate with gh auth login --hostname github.com",
		)
	}
	return out.Bytes(), nil
}

type pullRequest struct {
	Number   int        `json:"number"`
	Title    string     `json:"title"`
	Body     string     `json:"body"`
	URL      string     `json:"html_url"`
	Draft    bool       `json:"draft"`
	State    string     `json:"state"`
	MergedAt *time.Time `json:"merged_at"`
	Updated  time.Time  `json:"updated_at"`
	Head     struct {
		SHA string `json:"sha"`
		Ref string `json:"ref"`
	} `json:"head"`
	Base struct {
		SHA string `json:"sha"`
		Ref string `json:"ref"`
	} `json:"base"`
}

func (s Sources) github(ctx context.Context, repository string) ([]event.WorkflowSource, error) {
	if !repositoryPattern.MatchString(repository) || strings.Contains(repository, "..") {
		return nil, errors.New("GitHub repository must be owner/repo")
	}
	run := s.GitHub
	if run == nil {
		run = githubCommand
	}
	var out []event.WorkflowSource
	seen := map[int]bool{}
	total := 0
	for page := 1; page <= sourcePages; page++ {
		prs, err := githubPage(ctx, run, repository, page, &total)
		if err != nil {
			return nil, err
		}
		converted, err := githubSources(repository, prs, seen)
		if err != nil {
			return nil, err
		}
		out = append(out, converted...)
		if len(prs) < 100 {
			return out, nil
		}
	}
	return nil, errors.New("GitHub pagination exceeds 100 pages; poll incomplete")
}

func (s Sources) env(key string) string {
	if s.Getenv != nil {
		return s.Getenv(key)
	}
	return os.Getenv(key)
}

func jiraHost(raw string) (string, error) {
	if !strings.Contains(raw, "://") {
		raw = "https://" + raw
	}
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "https" || u.Hostname() == "" || u.User != nil ||
		u.RawQuery != "" ||
		u.Fragment != "" ||
		(u.Path != "" && u.Path != "/") {
		return "", errors.New("JIRA_HOST must be an HTTPS host without path or credentials")
	}
	return "https://" + u.Host, nil
}

type jiraPage struct {
	Issues []struct {
		ID     string `json:"id"`
		Key    string `json:"key"`
		Fields struct {
			Summary     string          `json:"summary"`
			Updated     string          `json:"updated"`
			Description json.RawMessage `json:"description"`
		} `json:"fields"`
	} `json:"issues"`
	Next string `json:"nextPageToken"`
	Last bool   `json:"isLast"`
}

func (s Sources) jira(ctx context.Context, jql string) ([]event.WorkflowSource, error) {
	host, email, token, client, err := s.jiraConfig()
	if err != nil {
		return nil, err
	}
	var out []event.WorkflowSource
	seen, tokens := map[string]bool{}, map[string]bool{}
	next := ""
	total := 0
	for range sourcePages {
		page, err := boundedJiraPage(ctx, client, host, email, token, jql, next, &total)
		if err != nil {
			return nil, err
		}
		converted, err := page.sources(host, seen)
		if err != nil {
			return nil, err
		}
		out = append(out, converted...)
		if page.Last {
			return out, nil
		}
		if invalidJiraToken(page.Next, tokens) {
			return nil, errors.New(
				"jira pagination has missing or repeated nextPageToken; poll incomplete",
			)
		}
		tokens[page.Next] = true
		next = page.Next
	}
	return nil, errors.New("jira pagination exceeds 100 pages; narrow the JQL")
}

func jiraRequest(
	ctx context.Context,
	client *http.Client,
	host, email, token, jql, next string,
) (jiraPage, int, error) {
	fields := map[string]any{
		"jql":        jql,
		"maxResults": 100,
		"fields":     []string{"summary", "description", "updated"},
	}
	if next != "" {
		fields["nextPageToken"] = next
	}
	payload, _ := json.Marshal(fields)
	req, err := http.NewRequestWithContext(
		ctx,
		http.MethodPost,
		host+"/rest/api/3/search/jql",
		bytes.NewReader(payload),
	)
	if err != nil {
		return jiraPage{}, 0, errors.New("invalid Jira request")
	}
	req.SetBasicAuth(email, token)
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json")
	resp, err := client.Do(req)
	if err != nil {
		return jiraPage{}, 0, errors.New(
			"jira search failed; check HTTPS connectivity and server credentials",
		)
	}
	defer func() { _ = resp.Body.Close() }()
	if resp.StatusCode != http.StatusOK {
		return jiraPage{}, 0, fmt.Errorf(
			"jira search returned HTTP %d; check credentials and JQL",
			resp.StatusCode,
		)
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, sourceBytes+1))
	if err != nil || len(data) > sourceBytes {
		return jiraPage{}, 0, errors.New("jira response unreadable or exceeds 8 MiB")
	}
	var page jiraPage
	if err := json.Unmarshal(data, &page); err != nil {
		return page, 0, errors.New("jira returned invalid search data")
	}
	return page, len(data), nil
}

func githubSources(
	repository string,
	prs []pullRequest,
	seen map[int]bool,
) ([]event.WorkflowSource, error) {
	var out []event.WorkflowSource
	for _, pr := range prs {
		if pr.Number <= 0 || seen[pr.Number] {
			return nil, errors.New(
				"GitHub pagination repeated or omitted a pull request ID; retry the poll",
			)
		}
		seen[pr.Number] = true
		out = append(out, pr.source(repository))
	}
	return out, nil
}

// source reports a selected-state digest; the polling index assigns observation identities.
func (pr pullRequest) source(repository string) event.WorkflowSource {
	version, _ := json.Marshal(struct {
		Title, Body, State, HeadSHA, HeadRef, BaseSHA, BaseRef string
		Draft, Merged                                          bool
	}{pr.Title, pr.Body, pr.State, pr.Head.SHA, pr.Head.Ref, pr.Base.SHA, pr.Base.Ref, pr.Draft, pr.MergedAt != nil})
	return event.WorkflowSource{
		Kind:    "github",
		ID:      repository + "#" + strconv.Itoa(pr.Number),
		Version: ExecutionID(repository, string(version)),
		Title:   pr.Title,
		URL:     pr.URL,
		Summary: clip(pr.Body, 16384),
		Time:    pr.Updated,
	}
}

func (page jiraPage) sources(host string, seen map[string]bool) ([]event.WorkflowSource, error) {
	var out []event.WorkflowSource
	for _, issue := range page.Issues {
		if issue.ID == "" || seen[issue.ID] {
			return nil, errors.New("jira returned missing or duplicate issue IDs; poll incomplete")
		}
		seen[issue.ID] = true
		updated, err := jiraTime(issue.Fields.Updated)
		if err != nil {
			return nil, err
		}
		out = append(
			out,
			event.WorkflowSource{
				Kind:    "jira",
				ID:      issue.ID,
				Version: issue.Fields.Updated,
				Title:   issue.Key + ": " + issue.Fields.Summary,
				URL:     host + "/browse/" + url.PathEscape(issue.Key),
				Summary: clip(string(issue.Fields.Description), 16384),
				Time:    updated,
			},
		)
	}
	return out, nil
}

func jiraTime(text string) (time.Time, error) {
	updated, err := time.Parse("2006-01-02T15:04:05.999-0700", text)
	if err != nil {
		updated, err = time.Parse(time.RFC3339Nano, text)
	}
	if err != nil {
		return time.Time{}, errors.New("jira returned invalid issue updated time")
	}
	return updated, nil
}

func (s Sources) jiraConfig() (string, string, string, *http.Client, error) {
	host, email, token := s.env("JIRA_HOST"), s.env("JIRA_EMAIL"), s.env("JIRA_ACCESS_TOKEN")
	if host == "" || email == "" || token == "" {
		return "", "", "", nil, errors.New(
			"jira polling requires JIRA_HOST, JIRA_EMAIL and JIRA_ACCESS_TOKEN on the server",
		)
	}
	host, err := jiraHost(host)
	if err != nil {
		return "", "", "", nil, err
	}
	client := http.Client{Timeout: 30 * time.Second}
	if s.Client != nil {
		client = *s.Client
	}
	client.CheckRedirect = func(*http.Request, []*http.Request) error { return errors.New("jira redirects are forbidden") }
	return host, email, token, &client, nil
}

func githubPage(
	ctx context.Context,
	run func(context.Context, ...string) ([]byte, error),
	repository string,
	page int,
	total *int,
) ([]pullRequest, error) {
	endpoint := fmt.Sprintf("repos/%s/pulls?state=all&per_page=100&page=%d", repository, page)
	data, err := run(ctx, "api", "--hostname", "github.com", "--method", "GET", endpoint)
	if err != nil {
		return nil, err
	}
	*total += len(data)
	if *total > sourceBytes {
		return nil, errors.New("GitHub poll exceeds 8 MiB; use a smaller repository")
	}
	var prs []pullRequest
	if err := json.Unmarshal(data, &prs); err != nil {
		return nil, errors.New("GitHub returned invalid pull requests")
	}
	return prs, nil
}

func boundedJiraPage(
	ctx context.Context,
	client *http.Client,
	host, email, token, jql, next string,
	total *int,
) (jiraPage, error) {
	page, n, err := jiraRequest(ctx, client, host, email, token, jql, next)
	if err != nil {
		return page, err
	}
	*total += n
	if *total > sourceBytes {
		return page, errors.New("jira poll exceeds 8 MiB; narrow the JQL")
	}
	return page, nil
}

func invalidJiraToken(next string, seen map[string]bool) bool { return next == "" || seen[next] }
