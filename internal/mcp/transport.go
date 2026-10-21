package mcp

import (
	"context"
	"errors"
	"io"
	"log/slog"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"time"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
)

func (m *Manager) connect(ctx context.Context, e Entry) (*sdk.ClientSession, func(), error) {
	startup, cancel := context.WithTimeout(ctx, e.Server.StartupTimeout())
	defer cancel()
	transport, cleanup, err := m.transport(startup, e)
	if err != nil {
		action := "transport unavailable"
		if e.Server.OAuth != nil {
			action = "authentication unavailable; run ev mcp auth " + e.Name
		}
		return nil, nil, safeError(startup, e.Name, action, err)
	}
	client := sdk.NewClient(&sdk.Implementation{Name: "ev", Version: "1"}, &sdk.ClientOptions{
		Logger:                 slog.New(slog.NewTextHandler(io.Discard, nil)),
		MultiRoundTrip:         &sdk.MultiRoundTripOptions{Disabled: true},
		ToolListChangedHandler: func(context.Context, *sdk.ToolListChangedRequest) { m.markDirty(e.Name) },
	})
	session, err := client.Connect(startup, transport, nil)
	if err != nil {
		cleanup()
		return nil, nil, safeError(startup, e.Name, "connection failed", err)
	}
	return session, sessionStop(session, cleanup), nil
}

func (m *Manager) transport(ctx context.Context, e Entry) (sdk.Transport, func(), error) {
	if e.Server.Transport == "stdio" {
		return m.stdio(e)
	}
	base := http.DefaultTransport.(*http.Transport).Clone()
	base.Proxy = nil
	// connections stay open for the turn: net/http never resends a POST
	// that reached the wire without GetBody or an idempotency key, which
	// RoundTrip strips.
	base.ResponseHeaderTimeout = e.Server.OperationTimeout()
	rt := &boundedHTTP{base: base, auth: &m.auth, entry: e}
	if e.Server.OAuth != nil {
		credential, err := m.auth.Credentials(ctx, e, "")
		if err != nil {
			return nil, nil, err
		}
		rt.loginID = credential.LoginID
	}
	client := &http.Client{
		Transport:     rt,
		CheckRedirect: func(*http.Request, []*http.Request) error { return errors.New("MCP redirects disabled") },
	}
	return &sdk.StreamableClientTransport{
		Endpoint:             e.Server.URL,
		HTTPClient:           client,
		MaxRetries:           -1,
		MaxEventSize:         maxMessage,
		DisableStandaloneSSE: e.Server.DisableStandaloneSSE,
	}, base.CloseIdleConnections, nil
}

type boundedHTTP struct {
	base         http.RoundTripper
	auth         *Auth
	entry        Entry
	loginID      string
	streamMu     sync.Mutex
	streamOpened bool
}

func (t *boundedHTTP) RoundTrip(req *http.Request) (*http.Response, error) {
	if err := t.checkStream(req); err != nil {
		return nil, err
	}
	if req.URL.String() != t.entry.Server.URL {
		return nil, errors.New("MCP endpoint changed")
	}
	// Cleanup must not refresh or release credentials, or outlive the turn.
	if req.Method == http.MethodDelete {
		return &http.Response{
			StatusCode: http.StatusNoContent,
			Header:     make(http.Header),
			Body:       io.NopCloser(strings.NewReader("")),
			Request:    req,
		}, nil
	}
	if err := validateEntry(req.Context(), t.auth.Config, t.entry); err != nil {
		return nil, err
	}

	// Credentials are refreshed locally, before dispatch. Never configure SDK OAuth,
	// which could retry an already-dispatched request after a challenge.
	headers, err := t.headers(req.Context())
	if err != nil {
		return nil, err
	}
	req = req.Clone(req.Context())
	req.Header = req.Header.Clone()
	for name, values := range headers {
		req.Header[name] = append([]string(nil), values...)
	}
	// POST is never replayable, including net/http's reused-connection retry path.
	req.GetBody = nil
	req.Header.Del("Idempotency-Key")
	req.Header.Del("X-Idempotency-Key")
	response, err := t.base.RoundTrip(req)
	if err != nil {
		return nil, err
	}
	response.Body = &boundedBody{ReadCloser: response.Body, left: maxMessage}
	return response, nil
}

type boundedBody struct {
	io.ReadCloser
	left int
}

func (b *boundedBody) Read(p []byte) (int, error) {
	if b.left <= 0 {
		return 0, errors.New("MCP response exceeds transport limit")
	}
	if len(p) > b.left {
		p = p[:b.left]
	}
	n, err := b.ReadCloser.Read(p)
	b.left -= n
	return n, err
}

func (m *Manager) stdio(e Entry) (sdk.Transport, func(), error) {
	env := mergeEnv(m.env, e.Server.Env)
	command, err := resolveCommand(e.Server.Command, m.config.Workspace, env)
	if err != nil {
		return nil, nil, err
	}
	cmd := exec.Command(command, e.Server.Args...)
	cmd.Dir = m.config.Workspace
	cmd.Env = env
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Stderr = io.Discard
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return nil, nil, err
	}
	stdin, err := cmd.StdinPipe()
	if err != nil {
		_ = stdout.Close()
		return nil, nil, err
	}
	if err = cmd.Start(); err != nil {
		_ = stdout.Close()
		_ = stdin.Close()
		return nil, nil, err
	}
	done := make(chan struct{})
	go func() { _ = cmd.Wait(); close(done) }()
	stop := processStop(cmd, stdin, stdout, done)
	return &sdk.IOTransport{Reader: stdout, Writer: stdin, MaxLineLength: maxMessage}, stop, nil
}

// resolveCommand uses only the child's PATH, never the daemon's. Empty and dot
// entries are ignored: running from cwd requires an explicit slash command or
// an absolute PATH entry. Other relative entries are rooted at the child's cwd.
func resolveCommand(command, dir string, env []string) (string, error) {
	if strings.ContainsRune(command, filepath.Separator) {
		return command, nil
	}
	path := ""
	for _, item := range env {
		if value, ok := strings.CutPrefix(item, "PATH="); ok {
			path = value
		}
	}
	return searchCommand(command, dir, path)
}

func searchCommand(command, dir, path string) (string, error) {
	for _, entry := range filepath.SplitList(path) {
		if filepath.Clean(entry) == "." {
			continue
		}
		if !filepath.IsAbs(entry) {
			entry = filepath.Join(dir, entry)
		}
		candidate, err := filepath.Abs(filepath.Join(entry, command))
		if err != nil {
			return "", err
		}
		info, err := os.Stat(candidate)
		if err == nil && info.Mode().IsRegular() && info.Mode().Perm()&0o111 != 0 {
			return candidate, nil
		}
	}
	return "", &exec.Error{Name: command, Err: exec.ErrNotFound}
}

func mergeEnv(base []string, overrides map[string]string) []string {
	values := map[string]string{}
	for _, item := range base {
		for i := 0; i < len(item); i++ {
			if item[i] == '=' {
				values[item[:i]] = item[i+1:]
				break
			}
		}
	}
	for key, value := range overrides {
		values[key] = value
	}
	out := make([]string, 0, len(values))
	for key, value := range values {
		out = append(out, key+"="+value)
	}
	return out
}

func (t *boundedHTTP) headers(ctx context.Context) (http.Header, error) {
	entry := t.entry
	entry.Server.OAuth = nil
	headers, err := t.auth.Headers(ctx, entry)
	if err != nil {
		return nil, err
	}
	if t.entry.Server.OAuth != nil {
		credential, err := t.auth.Credentials(ctx, t.entry, t.loginID)
		if err != nil {
			return nil, err
		}
		if t.loginID == "" || credential.LoginID != t.loginID {
			return nil, errors.New("MCP login changed")
		}
		headers.Set("Authorization", "Bearer "+credential.Token)
	}
	return headers, nil
}

func (t *boundedHTTP) checkStream(req *http.Request) error {
	// SDK v1.8.0 can resume a progressed SSE stream even with MaxRetries=-1.
	// Refuse resumption before network dispatch, including standalone GET restart.
	if req.Header.Get("Last-Event-ID") != "" {
		return errors.New("MCP stream resumption disabled")
	}
	if req.Method != http.MethodGet {
		return nil
	}
	t.streamMu.Lock()
	defer t.streamMu.Unlock()
	if t.streamOpened {
		return errors.New("MCP stream restart disabled")
	}
	t.streamOpened = true
	return nil
}

func sessionStop(session *sdk.ClientSession, cleanup func()) func() {
	var once sync.Once
	stop := func() {
		once.Do(func() {
			done := make(chan struct{})
			go func() { _ = session.Close(); close(done) }()
			select {
			case <-done:
			case <-time.After(2 * time.Second):
			}
			cleanup()
		})
	}
	return stop
}

func processStop(cmd *exec.Cmd, stdin, stdout io.Closer, done <-chan struct{}) func() {
	var once sync.Once
	stop := func() {
		once.Do(func() {
			_ = stdin.Close()
			_ = syscall.Kill(-cmd.Process.Pid, syscall.SIGTERM)
			select {
			case <-done:
			case <-time.After(250 * time.Millisecond):
			}
			_ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL)
			_ = stdout.Close()
			select {
			case <-done:
			case <-time.After(time.Second):
			}
		})
	}
	return stop
}
