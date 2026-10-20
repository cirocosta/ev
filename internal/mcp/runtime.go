package mcp

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"sort"
	"strings"
	"sync"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/cirocosta/ev/internal/llm"
)

const (
	maxMessage   = 2 << 20
	maxArguments = 128 << 10
)

// Match contains bounded remote tool search metadata.
type Match struct {
	Server      string `json:"server"`
	RemoteName  string `json:"remote_name"`
	Description string `json:"description"`
}

// Health contains redacted connection diagnostics.
type Health struct {
	Server string `json:"server"`
	Status string `json:"status"`
	Error  string `json:"error,omitempty"`
}
type selected struct {
	entry  Entry
	remote string
	spec   llm.ToolSpec
}
type peer struct {
	entry     Entry
	session   *sdk.ClientSession
	stop      func()
	tools     map[string]llm.ToolSpec
	attempted bool
	// err is a failed connection, final for the turn; last is the latest
	// other failure, shown by Health but retried on the next use.
	err, last error
}

// Manager owns resources for one native turn. Callbacks only mark dirty entries.
type Manager struct {
	mu      sync.Mutex
	dirtyMu sync.Mutex
	dirty   map[string]bool
	config  Config
	env     []string
	auth    Auth
	peers   map[string]*peer
	pending map[string]selected
	active  map[string]selected
	loaded  bool
	problem error
	closed  bool
}

// New returns a turn's manager. It reads configuration on first use, so a
// runtime that never asks for ev's tools never touches it.
func New(config Config, env []string, getenv func(string) string) *Manager {
	return &Manager{
		config:  config,
		env:     append([]string(nil), env...),
		auth:    Auth{Config: config, Getenv: getenv},
		peers:   map[string]*peer{},
		pending: map[string]selected{},
		active:  map[string]selected{},
		dirty:   map[string]bool{},
	}
}

// Open is New followed by reading configuration, without launching or
// connecting to any server.
func Open(
	ctx context.Context,
	config Config,
	env []string,
	getenv func(string) string,
) (*Manager, error) {
	m := New(config, env, getenv)
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := m.load(ctx); err != nil {
		return nil, err
	}
	return m, nil
}

// load reads configuration once per turn. A failure is kept as the turn's
// problem, which search reports instead of failing the turn.
func (m *Manager) load(ctx context.Context) error {
	if m.loaded {
		return m.problem
	}
	m.loaded = true
	cwd, err := m.config.canonical()
	if err != nil {
		m.problem = errors.New("MCP workspace unavailable")
		return m.problem
	}
	m.config.Workspace = cwd
	m.auth.Config = m.config
	entries, err := m.config.Usable(ctx)
	if err != nil {
		m.problem = err
		return err
	}
	for _, e := range entries {
		if authorized(e) {
			m.peers[e.Name] = &peer{entry: e}
		}
	}
	return nil
}

func authorized(
	e Entry,
) bool {
	return !e.Disabled && (e.Source == "profile" || e.Trust == "approved")
}

// Available reports whether this turn has authorized servers, or a
// configuration problem that search should report.
func (m *Manager) Available() bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	_ = m.load(context.Background())
	return !m.closed && (len(m.peers) > 0 || m.problem != nil)
}

func safeError(ctx context.Context, name, action string, causes ...error) error {
	for _, cause := range causes {
		if errors.Is(cause, context.Canceled) {
			return context.Canceled
		}
		if errors.Is(cause, context.DeadlineExceeded) {
			return context.DeadlineExceeded
		}
	}
	if ctx.Err() != nil {
		return ctx.Err()
	}
	return fmt.Errorf(
		"MCP server %s: %s; inspect configuration and reselect the tool",
		name,
		action,
	)
}

func (m *Manager) current(
	ctx context.Context,
	e Entry,
) error {
	return validateEntry(ctx, m.config, e)
}

func validateEntry(ctx context.Context, config Config, e Entry) error {
	entries, err := config.Usable(ctx)
	if err != nil {
		return safeError(ctx, e.Name, "configuration unavailable", err)
	}
	for _, now := range entries {
		if now.Name == e.Name && now.Source == e.Source && now.Fingerprint == e.Fingerprint &&
			authorized(now) {
			return nil
		}
	}
	return safeError(ctx, e.Name, "configuration or trust changed")
}

func (m *Manager) markDirty(
	name string,
) {
	m.dirtyMu.Lock()
	m.dirty[name] = true
	m.dirtyMu.Unlock()
}

func (m *Manager) takeDirty(name string) bool {
	m.dirtyMu.Lock()
	defer m.dirtyMu.Unlock()
	b := m.dirty[name]
	delete(m.dirty, name)
	return b
}

func (m *Manager) ready(ctx context.Context, p *peer) error {
	if m.closed {
		return errors.New("MCP turn is closed")
	}
	if err := m.current(ctx, p.entry); err != nil {
		return err
	}
	if !p.attempted {
		p.attempted = true
		p.session, p.stop, p.err = m.connect(ctx, p.entry)
	}
	if p.err != nil {
		return p.err
	}
	if p.tools == nil || m.takeDirty(p.entry.Name) {
		tools, err := catalog(ctx, p.session, p.entry)
		if err != nil {
			return err
		}
		p.tools = tools
	}
	p.last = nil
	return nil
}

// Search connects authorized servers and searches their catalogs.
func (m *Manager) Search(ctx context.Context, query string) ([]Match, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := m.load(ctx); err != nil {
		return nil, err
	}
	matches := []Match{}
	size := 2
	for _, name := range m.names() {
		p := m.peers[name]
		if err := m.ready(ctx, p); err != nil {
			p.last = err
			continue
		}
		additions, used := searchPeer(name, p.tools, query, 16<<10-size)
		matches = append(matches, additions...)
		size += used
	}
	sort.Slice(matches, func(i, j int) bool {
		return matches[i].Server+"\x00"+matches[i].RemoteName < matches[j].Server+"\x00"+matches[j].RemoteName
	})
	return matches, ctx.Err()
}

func (m *Manager) names() []string {
	names := make([]string, 0, len(m.peers))
	for name := range m.peers {
		names = append(names, name)
	}
	sort.Strings(names)
	return names
}

// Select stages a schema for the next model request.
func (m *Manager) Select(ctx context.Context, server, remote string) (llm.ToolSpec, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := m.load(ctx); err != nil {
		return llm.ToolSpec{}, err
	}
	p := m.peers[server]
	if p == nil {
		return llm.ToolSpec{}, errors.New("MCP server unavailable or not trusted")
	}
	if err := m.ready(ctx, p); err != nil {
		return llm.ToolSpec{}, err
	}
	spec, ok := p.tools[remote]
	if !ok {
		return llm.ToolSpec{}, errors.New("MCP tool not found")
	}
	if m.selectionSize(spec) > 256<<10 {
		return llm.ToolSpec{}, errors.New("MCP selected schema limit exceeded")
	}
	m.pending[spec.Name] = selected{p.entry, remote, spec}
	return cloneSpec(spec), nil
}

func cloneSpec(s llm.ToolSpec) llm.ToolSpec {
	s.Parameters = append(json.RawMessage(nil), s.Parameters...)
	return s
}

// Definitions promotes pending selections only when the next request is built.
func (m *Manager) Definitions() []llm.ToolSpec {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.closed {
		return nil
	}
	for name, s := range m.pending {
		m.active[name] = s
	}
	clear(m.pending)
	out := make([]llm.ToolSpec, 0, len(m.active))
	for _, s := range m.active {
		out = append(out, cloneSpec(s.spec))
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })
	return out
}

// Lookup resolves only advertised tool names for effect approval.
func (m *Manager) Lookup(name string) (string, string, bool) {
	m.mu.Lock()
	defer m.mu.Unlock()
	s, ok := m.active[name]
	return s.entry.Name, s.remote, ok && !m.closed
}

// Call revalidates identity and schema after the caller obtains approval.
func (m *Manager) Call(
	ctx context.Context,
	name string,
	args json.RawMessage,
) (string, bool, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	s, ok := m.active[name]
	if !ok {
		return "", false, errors.New("MCP tool was not advertised; select it for the next request")
	}
	if err := validArguments(args); err != nil {
		return "", false, err
	}
	p := m.peers[s.entry.Name]
	ctx, cancel := context.WithTimeout(ctx, p.entry.Server.OperationTimeout())
	defer cancel()
	if err := m.ready(ctx, p); err != nil {
		return "", false, err
	}
	// Refresh even without notifications: servers need not advertise listChanged.
	tools, err := catalog(ctx, p.session, p.entry)
	if err != nil {
		return "", false, err
	}
	p.tools = tools
	now, ok := tools[s.remote]
	if !ok || string(now.Parameters) != string(s.spec.Parameters) ||
		now.Description != s.spec.Description {
		return "", false, safeError(ctx, s.entry.Name, "tool schema changed")
	}
	if err := m.current(ctx, s.entry); err != nil {
		return "", false, err
	}
	result, err := p.session.CallTool(ctx, &sdk.CallToolParams{Name: s.remote, Arguments: args})
	if err != nil {
		return "", false, safeError(
			ctx,
			s.entry.Name,
			"call failed; outcome may be unknown, do not blindly repeat", err,
		)
	}
	return projectResult(result)
}

func validArguments(args []byte) error {
	if len(args) > maxArguments {
		return errors.New("MCP arguments exceed 128 KiB")
	}
	var obj map[string]json.RawMessage
	if Decode(args, &obj) != nil || obj == nil {
		return errors.New("MCP arguments must be a JSON object")
	}
	return nil
}

// Health reports connection state without connecting.
func (m *Manager) Health() []Health {
	m.mu.Lock()
	defer m.mu.Unlock()
	out := []Health{}
	for _, name := range m.names() {
		p := m.peers[name]
		status := "not connected"
		if p.session != nil {
			status = "connected"
		}
		diagnostic := ""
		if p.err != nil {
			status = "connection failed"
			diagnostic = p.err.Error()
		} else if p.last != nil {
			status = "unavailable"
			diagnostic = p.last.Error()
		}
		out = append(out, Health{Server: name, Status: status, Error: diagnostic})
	}
	return out
}

// Probe connects authorized servers without invoking tools.
func (m *Manager) Probe(ctx context.Context) []Health {
	m.mu.Lock()
	_ = m.load(ctx)
	for _, name := range m.names() {
		p := m.peers[name]
		if err := m.ready(ctx, p); err != nil {
			p.last = err
		}
	}
	m.mu.Unlock()
	return m.Health()
}

// Close releases all resources owned by this turn.
func (m *Manager) Close() error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.closed {
		return nil
	}
	m.closed = true
	for _, p := range m.peers {
		if p.stop != nil {
			p.stop()
		}
	}
	clear(m.active)
	clear(m.pending)
	return nil
}

// toolName is what the model calls a remote tool: mcp__SERVER__TOOL when
// the remote name fits model tool names (64 characters of [A-Za-z0-9_-]),
// else a cleaned, cut name with a hash of the original, so names stay
// readable in approvals and transcripts and never collide by cleaning.
func toolName(server, remote string) string {
	prefix := "mcp__" + server + "__"
	room := 64 - len(prefix)
	if len(remote) <= room && plainName(remote) {
		return prefix + remote
	}
	sum := sha256.Sum256([]byte(remote))
	suffix := "_" + hex.EncodeToString(sum[:4])
	clean := []byte(remote)
	for i, c := range clean {
		if !plainByte(c) {
			clean[i] = '_'
		}
	}
	return prefix + string(clean[:min(len(clean), room-len(suffix))]) + suffix
}

func plainName(s string) bool {
	for i := range len(s) {
		if !plainByte(s[i]) {
			return false
		}
	}
	return s != ""
}

func plainByte(c byte) bool {
	return c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c >= '0' && c <= '9' || c == '_' ||
		c == '-'
}

func (m *Manager) selectionSize(spec llm.ToolSpec) int {
	all := make(map[string]selected, len(m.active)+len(m.pending))
	for n, s := range m.active {
		all[n] = s
	}
	for n, s := range m.pending {
		all[n] = s
	}
	all[spec.Name] = selected{spec: spec}
	size := 2
	for _, s := range all {
		encoded, _ := json.Marshal(s.spec)
		size += len(encoded) + 1
	}
	return size
}

func searchPeer(
	name string,
	tools map[string]llm.ToolSpec,
	query string,
	budget int,
) ([]Match, int) {
	out := []Match{}
	size := 0
	names := make([]string, 0, len(tools))
	for n := range tools {
		names = append(names, n)
	}
	sort.Strings(names)
	for _, remote := range names {
		spec := tools[remote]
		if !strings.Contains(
			strings.ToLower(name+" "+remote+" "+spec.Description),
			strings.ToLower(query),
		) {
			continue
		}
		item := Match{name, remote, spec.Description}
		b, _ := json.Marshal(item)
		if size+len(b)+1 > budget {
			continue
		}
		size += len(b) + 1
		out = append(out, item)
	}
	return out, size
}
