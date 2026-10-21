// Package mcp owns native MCP configuration and credentials.
package mcp

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"time"
)

const configLimit = 1 << 20

var errProfileUnavailable = errors.New(
	"MCP profile storage unavailable; configure an execution-host profile directory",
)

// Server is a complete launch or HTTP definition.
type Server struct {
	Transport            string            `json:"transport"`
	URL                  string            `json:"url,omitempty"`
	BearerEnv            string            `json:"bearer_env,omitempty"`
	Command              string            `json:"command,omitempty"`
	Args                 []string          `json:"args,omitempty"`
	Env                  map[string]string `json:"env,omitempty"`
	Headers              map[string]string `json:"headers,omitempty"`
	HeaderEnv            map[string]string `json:"header_env,omitempty"`
	Disabled             bool              `json:"disabled,omitempty"`
	DisableStandaloneSSE bool              `json:"disable_standalone_sse,omitempty"`
	StartupTimeoutMS     *int              `json:"startup_timeout_ms,omitempty"`
	OperationTimeoutMS   *int              `json:"operation_timeout_ms,omitempty"`
	OAuth                *OAuthConfig      `json:"oauth,omitempty"`
}

// Config locates execution-host profile and exact-workspace files.
type Config struct{ ProfileDir, Workspace string }

// Entry is redacted metadata; Server is available only to explicit inspection.
type Entry struct {
	Name        string `json:"name"`
	Source      string `json:"source"`
	Transport   string `json:"transport"`
	Trust       string `json:"trust"`
	Fingerprint string `json:"fingerprint"`
	Disabled    bool   `json:"disabled"`
	Server      Server `json:"-"`
}
type configFile struct {
	Servers map[string]Server `json:"servers"`
}

// safeName joins letters and digits with single hyphens or underscores,
// so mcp__SERVER__TOOL names a single server.
var safeName = regexp.MustCompile(`^[A-Za-z0-9]+([_-][A-Za-z0-9]+)*$`)

// StartupTimeout is the bounded connection deadline.
func (s Server) StartupTimeout() time.Duration { return timeout(s.StartupTimeoutMS, 10*time.Second) }

// OperationTimeout is the bounded per-call deadline.
func (s Server) OperationTimeout() time.Duration {
	return timeout(s.OperationTimeoutMS, 60*time.Second)
}

func timeout(v *int, d time.Duration) time.Duration {
	if v != nil {
		return time.Duration(*v) * time.Millisecond
	}
	return d
}

// ValidateServer checks a complete definition without resolving credentials.
func ValidateServer(name string, s Server) error {
	if len(name) > 32 || !safeName.MatchString(name) {
		return errors.New(
			"MCP server name must be 1-32 ASCII letters and digits, " +
				"joined by single hyphens or underscores",
		)
	}
	if err := validateTransport(s); err != nil {
		return err
	}
	if s.BearerEnv != "" && !validVariable(s.BearerEnv) {
		return errors.New("invalid bearer environment variable")
	}
	if err := validateCommand(s); err != nil {
		return err
	}
	if err := validateTimeouts(s); err != nil {
		return err
	}
	if err := validateHeaders(s); err != nil {
		return err
	}
	return validateOAuth(s)
}

func validateTransport(s Server) error {
	switch s.Transport {
	case "stdio":
		if s.DisableStandaloneSSE {
			return errors.New("disable_standalone_sse requires HTTP transport")
		}
		if s.Command == "" || strings.ContainsRune(s.Command, 0) || s.URL != "" ||
			s.BearerEnv != "" {
			return errors.New("stdio requires command and no HTTP credentials or URL")
		}
	case "http":
		if s.Command != "" || len(s.Args) > 0 || len(s.Env) > 0 {
			return errors.New("HTTP cannot use command, args or env")
		}
		return validateHTTPServer(s.URL)
	default:
		return errors.New("MCP transport must be stdio or http")
	}
	return nil
}

func validateHTTPServer(address string) error {
	u, err := url.Parse(address)
	if err != nil || u.Hostname() == "" || u.User != nil || u.Fragment != "" || u.Opaque != "" {
		return errors.New("invalid MCP HTTP URL")
	}
	loopback := strings.EqualFold(u.Hostname(), "localhost")
	if ip := net.ParseIP(u.Hostname()); ip != nil {
		loopback = ip.IsLoopback()
	}
	if u.Scheme != "https" && (u.Scheme != "http" || !loopback) {
		return errors.New("MCP URL requires HTTPS or loopback HTTP")
	}
	return nil
}

func validVariable(s string) bool {
	return s != "" && len(s) <= 256 && !strings.ContainsAny(s, "=\x00\r\n")
}

func fingerprint(s Server) string {
	b, _ := json.Marshal(s)
	h := sha256.Sum256(b)
	return hex.EncodeToString(h[:])
}

func (c Config) canonical() (string, error) {
	p := c.Workspace
	if p == "" {
		return "", errors.New("MCP workspace is required")
	}
	p, e := filepath.Abs(p)
	if e != nil {
		return "", e
	}
	return filepath.EvalSymlinks(p)
}

// List reads configuration and trust without executing commands or using
// the network. Any invalid file fails it, so management sees every problem.
func (c Config) List(ctx context.Context) ([]Entry, error) {
	return c.list(ctx, true)
}

// Usable is List for turns: a project .mcp.json that ev cannot use, such
// as another tool's file of the same name, adds no servers instead of
// failing every turn in that workspace.
func (c Config) Usable(ctx context.Context) ([]Entry, error) {
	return c.list(ctx, false)
}

func (c Config) list(ctx context.Context, strict bool) ([]Entry, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	cwd, err := c.canonical()
	if err != nil {
		return nil, errors.New("MCP workspace is unavailable")
	}
	project, err := loadConfig(filepath.Join(cwd, ".mcp.json"), false)
	if err != nil && strict {
		return nil, err
	}
	profile, err := c.loadProfile()
	if err != nil {
		return nil, err
	}
	approvals, err := c.loadTrust()
	if err != nil {
		return nil, err
	}
	return mergeEntries(cwd, project, profile, approvals)
}

func (c Config) loadProfile() (configFile, error) {
	if c.ProfileDir == "" {
		return configFile{}, nil
	}
	return loadConfig(filepath.Join(c.ProfileDir, "mcp.json"), true)
}

func mergeEntries(
	cwd string,
	project, profile configFile,
	approvals map[string]string,
) ([]Entry, error) {
	merged := map[string]Entry{}
	for name, s := range project.Servers {
		fp := fingerprint(s)
		trust := "unapproved"
		if v := approvals[trustKey(cwd, name, fp)]; v != "" {
			trust = v
		}
		merged[name] = Entry{name, "project", s.Transport, trust, fp, s.Disabled, s}
	}
	for name, s := range profile.Servers {
		merged[name] = Entry{
			name,
			"profile",
			s.Transport,
			"approved",
			fingerprint(s),
			s.Disabled,
			s,
		}
	}
	if len(merged) > 32 {
		return nil, errors.New("MCP configuration exceeds 32 servers")
	}
	out := make([]Entry, 0, len(merged))
	for _, e := range merged {
		out = append(out, e)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })
	return out, nil
}

func loadConfig(path string, private bool) (configFile, error) {
	var f configFile
	b, err := readBounded(path, private)
	if errors.Is(err, os.ErrNotExist) {
		return f, nil
	}
	if err != nil {
		hint := "keep it a regular file"
		if private {
			hint += " that only you can read (chmod 600)"
		}
		return configFile{}, fmt.Errorf("cannot read %s safely: %s", path, hint)
	}
	if err = Decode(b, &f); err != nil {
		return configFile{}, fmt.Errorf("%s is not ev MCP configuration: %w", path, err)
	}
	if len(f.Servers) > 32 {
		return configFile{}, fmt.Errorf("%s has more than 32 servers", path)
	}
	for n, s := range f.Servers {
		if err = ValidateServer(n, s); err != nil {
			return configFile{}, fmt.Errorf("%s: server %q: %w", path, safeLabel(n), err)
		}
	}
	return f, nil
}

func safeLabel(s string) string {
	if len(s) > 32 || !safeName.MatchString(s) {
		return "invalid-name"
	}
	return s
}

func validateCommand(s Server) error {
	if len(s.Args) > 256 || len(s.Env) > 256 {
		return errors.New("MCP command environment or arguments exceed limit")
	}
	for k, v := range s.Env {
		if !validVariable(k) || strings.ContainsRune(v, 0) {
			return errors.New("invalid MCP environment")
		}
	}
	for _, v := range s.Args {
		if strings.ContainsRune(v, 0) {
			return errors.New("invalid MCP argument")
		}
	}
	return nil
}

func validateTimeouts(s Server) error {
	for _, v := range []*int{s.StartupTimeoutMS, s.OperationTimeoutMS} {
		if v != nil && (*v < 100 || *v > 300000) {
			return errors.New("MCP timeout must be between 100 and 300000 ms")
		}
	}
	return nil
}
