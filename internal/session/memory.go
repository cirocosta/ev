package session

import (
	"cmp"
	"errors"
	"fmt"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
)

const memoryInstructions = `Memory: the memory tool keeps short facts across turns and sessions.
Levels: session (this session; survives compaction), project (this
repository, on every machine), machine (this computer: toolchains, paths,
quirks). Before your final answer, ask whether you learned something a
later session would be glad to know, and if so add it. When a command
failed and you found what makes it work, that is worth remembering
("Integration tests need the docker daemon; start it with colima start.").
So is a setting the project does not document, or a preference the user
stated. Most turns learn nothing worth keeping. Never remember secrets, transient state (the current
branch, a running process, task progress), guesses, or what the project's
own docs already say. When a fact exists, update it rather than adding
another; forget facts that proved wrong. Write each fact as one or two
plain sentences that stand alone.`

// recallLocked adds a memory message when the model should learn of
// facts: at the start of a turn, before its input, with the input as the
// query, and after a compaction, fresh, with the budget of a first
// message, since the summary dropped what the model saw. It adds nothing
// when nothing changed.
func (s *Session) recallLocked(query string, fresh bool) error {
	store := s.deps.Memory
	if store == nil {
		return nil
	}
	pool := memory.Pool{Project: s.project, Machine: store.Machine}
	pool.Facts = s.state.SessionFacts()
	if s.project != "" {
		pool.Facts = append(pool.Facts, store.Facts(event.LevelProject, s.project, false)...)
	}
	pool.Facts = append(pool.Facts, store.Facts(event.LevelMachine, "", false)...)
	seen := s.state.Recalled()
	budget := memory.FirstBudget
	if s.state.Session.Parent != nil {
		budget = memory.ChildBudget
	}
	recall := memory.Recall(pool, seen, query, budget, fresh)
	if len(recall.Facts) == 0 && len(recall.Forgotten) == 0 {
		return nil
	}
	text := memory.Text(recall, pool, seen)
	for i, f := range recall.Facts {
		// the log keeps what the model saw, not each fact's provenance.
		recall.Facts[i] = event.Fact{
			ID: f.ID, Level: f.Level, Scope: f.Scope, Text: f.Text, Pinned: f.Pinned,
			Updated: f.Updated,
		}
	}
	return s.appendLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.User, Text: text},
		Memory:  &recall,
	}})
}

// sessionFacts returns the session's own facts that are not forgotten.
func (s *Session) sessionFacts() []event.Fact {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state.SessionFacts()
}

// Facts returns the session's own facts, and forgotten ones with all.
func (s *Session) Facts(all bool) []event.Fact {
	s.mu.Lock()
	defer s.mu.Unlock()
	if !all {
		return s.state.SessionFacts()
	}
	return s.state.AllSessionFacts()
}

// Project is the project key of the session's directory, empty when it
// is in no checkout with an origin or the server keeps no memory.
func (s *Session) Project() string {
	return s.project
}

// AddFact adds a fact to the session, written by a person. Unless force
// is set, a fact close to one the session holds is refused with
// *memory.Similar.
func (s *Session) AddFact(d memory.Draft, by event.FactSource, force bool) (event.Fact, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	facts := s.state.SessionFacts()
	if len(facts) >= memory.MaxSession {
		return event.Fact{}, fmt.Errorf("this session holds %d facts; forget some first",
			memory.MaxSession)
	}
	d.Level, d.Scope = event.LevelSession, s.state.Session.ID
	v, err := memory.New(d, by, time.Now())
	if err != nil {
		return event.Fact{}, err
	}
	if similar, ok := memory.FindSimilar(facts, v.Text, ""); ok && !force {
		return event.Fact{}, &memory.Similar{Fact: similar}
	}
	for _, ok := s.state.SessionFact(v.ID); ok; _, ok = s.state.SessionFact(v.ID) {
		v.ID = memory.NewID()
	}
	return v.Fact, s.appendLocked(event.Event{Type: event.TypeMemory, Memory: &v})
}

// ChangeFact applies edit to the session's fact id. A move to the
// project or the machine gives the fact to the store and leaves a
// tombstone here; the fact is returned as the edit left it.
func (s *Session) ChangeFact(id string, edit memory.Edit, by event.FactSource) (event.Fact, error) {
	return s.writeFact(id, func(f event.Fact) (event.Version, error) {
		switch edit.Level {
		case event.LevelSession:
			edit.Scope = s.state.Session.ID
		case event.LevelProject:
			edit.Scope = cmp.Or(edit.Scope, s.project)
		}
		v, err := memory.Apply(f, edit, by, memory.After(f.Updated, time.Now()))
		if err != nil || v.Level != event.LevelSession || v.Text == f.Text || v.Forgotten {
			return v, err
		}
		if similar, ok := memory.FindSimilar(s.state.SessionFacts(), v.Text, f.ID); ok {
			return v, &memory.Similar{Fact: similar}
		}
		return v, nil
	})
}

// RevertFact restores the content of the version of the session's fact
// id that was written at updated.
func (s *Session) RevertFact(
	id string,
	updated time.Time,
	by event.FactSource,
) (event.Fact, error) {
	return s.writeFact(id, func(f event.Fact) (event.Version, error) {
		for _, old := range s.historyLocked(id) {
			if old.Updated.Equal(updated) && old.Level == event.LevelSession {
				return memory.Revert(f, old, by, memory.After(f.Updated, time.Now())), nil
			}
		}
		return event.Version{}, fmt.Errorf("fact %s has no session version written at %s",
			id, updated.Format(time.RFC3339Nano))
	})
}

// writeFact records the version that change makes of the session's fact
// id, under the session's lock. A version at another level goes to the
// store first, outside the lock, since the store writes a file; a failed
// write there leaves the fact in the session.
func (s *Session) writeFact(
	id string,
	change func(event.Fact) (event.Version, error),
) (event.Fact, error) {
	s.mu.Lock()
	f, ok := s.state.SessionFact(id)
	if !ok || f.Level != event.LevelSession {
		s.mu.Unlock()
		return event.Fact{}, memory.ErrNotFound
	}
	v, err := change(f)
	s.mu.Unlock()
	if err != nil {
		return event.Fact{}, err
	}
	if v.Level != event.LevelSession {
		if v, err = s.giveFact(v); err != nil {
			return event.Fact{}, err
		}
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	return v.Fact, s.appendLocked(event.Event{Type: event.TypeMemory, Memory: &v})
}

// giveFact stores v, a session fact moving to the project or the
// machine.
func (s *Session) giveFact(v event.Version) (event.Version, error) {
	switch {
	case s.deps.Memory == nil:
		return v, errors.New("this server keeps no project or machine memory")
	case v.Level == event.LevelProject && v.Scope == "":
		return v, errors.New("this session is in no project")
	case len(s.deps.Memory.Facts(v.Level, v.Scope, false)) >= memory.MaxFacts:
		return v, fmt.Errorf("that %s holds %d facts; forget or merge some first",
			v.Level, memory.MaxFacts)
	}
	return s.deps.Memory.Put(v)
}

// TakeFact records v, a fact moving into the session from the store,
// which writes its tombstone after.
func (s *Session) TakeFact(v event.Version) (event.Fact, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.state.SessionFacts()) >= memory.MaxSession {
		return event.Fact{}, fmt.Errorf("this session holds %d facts; forget some first",
			memory.MaxSession)
	}
	v.Level, v.Scope, v.Forgotten = event.LevelSession, s.state.Session.ID, false
	return v.Fact, s.appendLocked(event.Event{Type: event.TypeMemory, Memory: &v})
}

// FactHistory returns every version of the session's fact id in its log,
// oldest first: what memory calls wrote and what people changed.
func (s *Session) FactHistory(id string) []event.Version {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.historyLocked(id)
}

func (s *Session) historyLocked(id string) []event.Version {
	var out []event.Version
	for _, e := range s.events {
		switch {
		case e.Memory != nil && e.Memory.ID == id:
			out = append(out, *e.Memory)
		case e.Message != nil && e.Message.Facts != nil && e.Message.Facts.Memory != nil &&
			!e.Message.Failed:
			by := event.FactSource{Session: s.state.Session.ID, Call: e.Message.ToolCallID}
			out = append(out, callVersions(e.Message.Facts.Memory, id, by)...)
		}
	}
	return out
}

// callVersions are the versions of fact id that a memory call wrote.
func callVersions(m *event.MemoryFacts, id string, by event.FactSource) []event.Version {
	change := map[string]string{
		event.MemoryAdd: event.ChangeAdd, event.MemoryUpdate: event.ChangeUpdate,
		event.MemoryForget: event.ChangeForget,
	}[m.Action]
	if change == "" {
		return nil
	}
	var out []event.Version
	for _, f := range m.Facts {
		if f.ID == id {
			out = append(out, event.Version{Fact: f, Change: change, By: by})
		}
	}
	return out
}

// lastInputLocked is the text of the latest input the model saw, which
// chooses the facts a memory message shows after a compaction.
func (s *Session) lastInputLocked() string {
	for i := len(s.state.Messages) - 1; i >= 0; i-- {
		if m := s.state.Messages[i]; m.Role == llm.User && m.Input != "" {
			return m.Text
		}
	}
	return ""
}
