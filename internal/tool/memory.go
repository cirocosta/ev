package tool

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/memory"
)

// MemoryTool names the tool that keeps and finds facts.
const MemoryTool = "memory"

// maxFound bounds the facts one search returns.
const maxFound = 10

// MemoryRequest is the input of one memory call.
type MemoryRequest struct {
	Action string   `json:"action"`
	Level  string   `json:"level"`
	ID     string   `json:"id"`
	Text   string   `json:"text"`
	Tags   []string `json:"tags"`
	Query  string   `json:"query"`
	Reason string   `json:"reason"`
}

// Remembering adds the memory tool, whose machine and project facts live
// in store; a session's own facts live in its log.
func (s *Set) Remembering(store *memory.Store) *Set {
	s.tools = append(s.tools, memoryTool(store))
	return s
}

func memoryTool(store *memory.Store) Tool {
	return Tool{
		Spec: spec(MemoryTool,
			"Keep short facts that will save work later, and find them. add: level and "+
				"text (one or two sentences that stand alone), optional tags. update: id, "+
				"and a new text or level, or both; it also marks the fact verified. forget: "+
				"id and reason. search: query, optional level. Levels: session (this "+
				"session only), project (this repository, on every machine), machine (this "+
				"computer: toolchains, paths, quirks). Prefer updating a fact to adding a "+
				"near duplicate. Never store secrets.",
			`{"action":{"type":"string","enum":["add","update","forget","search"]},`+
				`"level":{"type":"string","enum":["session","project","machine"]},`+
				`"id":{"type":"string","description":"the fact's id, such as m3f9a01c2d4"},`+
				`"text":{"type":"string","maxLength":`+fmt.Sprint(memory.MaxText)+`},`+
				`"tags":{"type":"array","items":{"type":"string"},"maxItems":`+
				fmt.Sprint(memory.MaxTags)+`},`+
				`"query":{"type":"string","description":"words to look for"},`+
				`"reason":{"type":"string","description":"why the fact is wrong or obsolete"}}`,
			"action"),
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			var request MemoryRequest
			if err := decode(args, &request); err != nil {
				return Result{}, err
			}
			call := CallFrom(ctx)
			m := &memoryCall{
				store: store, call: call, project: call.Project,
				source: event.FactSource{
					Session: call.Session, Turn: call.Turn, Call: call.ID, Machine: store.Machine,
				},
			}
			text, facts, err := m.run(request)
			if err != nil {
				return Result{}, err
			}
			return Result{Text: text, Facts: &event.Facts{Memory: &event.MemoryFacts{
				Action: request.Action, Facts: facts,
			}}}, nil
		},
	}
}

// memoryCall runs one memory call of a session.
type memoryCall struct {
	store   *memory.Store
	call    Call
	project string
	source  event.FactSource
}

func (m *memoryCall) run(r MemoryRequest) (string, []event.Fact, error) {
	switch r.Action {
	case event.MemoryAdd:
		return m.add(r)
	case event.MemoryUpdate:
		return m.update(r)
	case event.MemoryForget:
		return m.forget(r)
	case event.MemorySearch:
		return m.search(r)
	}
	return "", nil, fmt.Errorf("action %q is not add, update, forget, or search", r.Action)
}

// scope returns the scope of a level for this session.
func (m *memoryCall) scope(level string) (string, error) {
	switch level {
	case event.LevelSession:
		if m.call.SessionFacts == nil {
			return "", errors.New("this session keeps no session facts; use project or machine")
		}
		return m.call.Session, nil
	case event.LevelProject:
		if m.project == "" {
			return "", errors.New("this directory is not in a git checkout with an origin " +
				"remote, so it has no project memory; use session or machine")
		}
		return m.project, nil
	case event.LevelMachine:
		return "", nil
	}
	return "", fmt.Errorf("level %q is not session, project, or machine", level)
}

func (m *memoryCall) sessionFacts() []event.Fact {
	if m.call.SessionFacts == nil {
		return nil
	}
	return m.call.SessionFacts()
}

func (m *memoryCall) add(r MemoryRequest) (string, []event.Fact, error) {
	if r.Text == "" {
		return "", nil, errors.New("add needs a text")
	}
	scope, err := m.scope(r.Level)
	if err != nil {
		return "", nil, err
	}
	draft := memory.Draft{Level: r.Level, Scope: scope, Text: r.Text, Tags: r.Tags}
	if r.Level != event.LevelSession {
		v, err := m.store.Add(draft, m.source, false)
		if err != nil {
			return "", nil, err
		}
		return m.wrote("Remembered", v.Fact), []event.Fact{v.Fact}, nil
	}
	v, err := m.addSession(draft)
	if err != nil {
		return "", nil, err
	}
	return m.wrote("Remembered", v.Fact), []event.Fact{v.Fact}, nil
}

// addSession makes a session fact, which the log keeps once the call's
// result is recorded.
func (m *memoryCall) addSession(d memory.Draft) (event.Version, error) {
	facts := m.sessionFacts()
	if len(facts) >= memory.MaxSession {
		return event.Version{}, fmt.Errorf("this session holds %d facts; forget some first",
			memory.MaxSession)
	}
	v, err := memory.New(d, m.source, time.Now())
	if err != nil {
		return v, err
	}
	if similar, ok := memory.FindSimilar(facts, v.Text, ""); ok {
		return v, &memory.Similar{Fact: similar}
	}
	return v, nil
}

func (m *memoryCall) wrote(verb string, f event.Fact) string {
	where := f.Level
	if f.Level == event.LevelProject {
		where += " " + f.Scope
	}
	return fmt.Sprintf("%s %s (%s): %s", verb, f.ID, where, f.Text)
}

func (m *memoryCall) update(r MemoryRequest) (string, []event.Fact, error) {
	if r.Text == "" && r.Level == "" {
		return "", nil, errors.New("update needs a new text, a new level, or both")
	}
	edit := memory.Edit{Verify: true, Reason: r.Reason}
	if r.Text != "" {
		edit.Text = &r.Text
	}
	if r.Tags != nil {
		edit.Tags = &r.Tags
	}
	if r.Level != "" {
		scope, err := m.scope(r.Level)
		if err != nil {
			return "", nil, err
		}
		edit.Level, edit.Scope = r.Level, scope
	}
	f, err := m.change(r.ID, edit)
	if err != nil {
		return "", nil, err
	}
	return m.wrote("Updated", f), []event.Fact{f}, nil
}

func (m *memoryCall) forget(r MemoryRequest) (string, []event.Fact, error) {
	forgotten := true
	f, err := m.change(r.ID, memory.Edit{Forgotten: &forgotten, Reason: r.Reason})
	if err != nil {
		return "", nil, err
	}
	return fmt.Sprintf("Forgot %s: %s", f.ID, f.Text), []event.Fact{f}, nil
}

// change edits the fact with id wherever it lives and returns it as the
// edit left it: a store fact in the store, a session fact in the result
// that the log keeps, and a fact that moves between the two in both.
func (m *memoryCall) change(id string, edit memory.Edit) (event.Fact, error) {
	if id == "" {
		return event.Fact{}, errors.New("give the id of the fact")
	}
	if f, ok := m.findSession(id); ok {
		return m.changeSession(f, edit)
	}
	if f, ok := m.store.Get(id); !ok || f.Forgotten || !m.visible(f) {
		return event.Fact{}, fmt.Errorf("no fact %s; search memory for its id", id)
	}
	versions, err := m.store.Change(id, edit, m.source)
	if err != nil {
		return event.Fact{}, err
	}
	last := versions[len(versions)-1].Fact
	if edit.Level != event.LevelSession {
		return last, nil
	}
	// the store wrote the tombstone; the log keeps the fact from here on.
	last.Level, last.Scope, last.Forgotten = event.LevelSession, m.call.Session, false
	return last, nil
}

func (m *memoryCall) findSession(id string) (event.Fact, bool) {
	facts := m.sessionFacts()
	i := slices.IndexFunc(facts, func(f event.Fact) bool { return f.ID == id })
	if i < 0 {
		return event.Fact{}, false
	}
	return facts[i], true
}

// visible reports whether this session may change f: a fact of its
// project or of the machine.
func (m *memoryCall) visible(f event.Fact) bool {
	return f.Level == event.LevelMachine || f.Level == event.LevelProject && f.Scope == m.project
}

func (m *memoryCall) changeSession(f event.Fact, edit memory.Edit) (event.Fact, error) {
	v, err := memory.Apply(f, edit, m.source, memory.After(f.Updated, time.Now()))
	if err != nil {
		return event.Fact{}, err
	}
	if v.Level == event.LevelSession {
		if v.Text != f.Text && !v.Forgotten {
			if similar, ok := memory.FindSimilar(m.sessionFacts(), v.Text, f.ID); ok {
				return event.Fact{}, &memory.Similar{Fact: similar}
			}
		}
		return v.Fact, nil
	}
	// a move out of the session: the store keeps the fact, and the
	// result tells the log to leave a tombstone.
	put, err := m.store.Put(v)
	if err != nil {
		return event.Fact{}, err
	}
	return put.Fact, nil
}

func (m *memoryCall) search(r MemoryRequest) (string, []event.Fact, error) {
	if r.Level != "" && !event.ValidLevel(r.Level) {
		return "", nil, fmt.Errorf("level %q is not session, project, or machine", r.Level)
	}
	var pool []event.Fact
	for _, level := range []string{event.LevelSession, event.LevelProject, event.LevelMachine} {
		if r.Level == "" || r.Level == level {
			pool = append(pool, m.facts(level)...)
		}
	}
	found := memory.Search(pool, r.Query, maxFound)
	if len(found) == 0 {
		return "No facts match " + cmp.Or(
			strings.TrimSpace(r.Query),
			"yet",
		) + ".", []event.Fact{}, nil
	}
	var b strings.Builder
	fmt.Fprintf(
		&b,
		"%d %s:",
		len(found),
		map[bool]string{true: "fact", false: "facts"}[len(found) == 1],
	)
	for _, f := range found {
		fmt.Fprintf(&b, "\n- %s [%s] %s", f.ID, f.Level, f.Text)
	}
	return b.String(), found, nil
}

func (m *memoryCall) facts(level string) []event.Fact {
	switch level {
	case event.LevelSession:
		return m.sessionFacts()
	case event.LevelProject:
		if m.project == "" {
			return nil
		}
		return m.store.Facts(level, m.project, false)
	}
	return m.store.Facts(level, "", false)
}
