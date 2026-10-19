package event

import (
	"strings"
	"time"
)

// Memory levels: what a fact is about, and so who sees it.
const (
	// LevelSession facts are what one session learned; they live in its
	// log and outlive its compactions.
	LevelSession = "session"
	// LevelProject facts are about a repository, keyed by its origin.
	LevelProject = "project"
	// LevelMachine facts are about the computer a server runs on.
	LevelMachine = "machine"
)

// ValidLevel reports whether level names a memory level.
func ValidLevel(level string) bool {
	return level == LevelSession || level == LevelProject || level == LevelMachine
}

// Fact is one remembered fact: one or two sentences at a level. Scope is
// the session id of a session fact and the project key of a project
// fact; a machine fact has none. A forgotten fact is a tombstone that
// keeps its text, so that forgetting can be undone.
type Fact struct {
	ID        string     `json:"id"`
	Level     string     `json:"level"`
	Scope     string     `json:"scope,omitzero"`
	Text      string     `json:"text"`
	Tags      []string   `json:"tags,omitzero"`
	Pinned    bool       `json:"pinned,omitzero"`
	Source    FactSource `json:"source,omitzero"`
	Created   time.Time  `json:"created,omitzero"`
	Updated   time.Time  `json:"updated,omitzero"`
	Verified  time.Time  `json:"verified,omitzero"`
	Forgotten bool       `json:"forgotten,omitzero"`
}

// FactSource says who wrote a fact or a change: a model's tool call in
// a session turn, a person through a client, or a routine.
type FactSource struct {
	Session string `json:"session,omitzero"`
	Turn    string `json:"turn,omitzero"`
	Call    string `json:"call,omitzero"`
	Client  string `json:"client,omitzero"`
	Routine string `json:"routine,omitzero"`
	// Machine is where the change was made.
	Machine string `json:"machine,omitzero"`
}

// Version is a fact as one change left it, with the change, who made
// it, and why. A fact is its newest version.
type Version struct {
	Fact
	// Change is one of the Change constants.
	Change string     `json:"change"`
	By     FactSource `json:"by,omitzero"`
	Reason string     `json:"reason,omitzero"`
	// Seq orders the versions of one store; it is not written.
	Seq uint64 `json:"seq,omitzero"`
}

// Changes a version records.
const (
	ChangeAdd     = "add"
	ChangeUpdate  = "update"
	ChangeForget  = "forget"
	ChangeRestore = "restore"
	ChangePin     = "pin"
	ChangeUnpin   = "unpin"
	ChangeMove    = "move"
	ChangeRevert  = "revert"
)

// Memory tool actions.
const (
	MemoryAdd    = "add"
	MemoryUpdate = "update"
	MemoryForget = "forget"
	MemorySearch = "search"
)

// MemoryFacts describe a memory tool call: the facts it wrote, as they
// are now, or the facts a search found.
type MemoryFacts struct {
	Action string `json:"action"`
	Facts  []Fact `json:"facts"`
}

// Recall is what a memory message shows the model: facts it had not
// seen or that changed since it saw them, the ids of facts forgotten
// since, and how many more facts it could search.
type Recall struct {
	Facts     []Fact   `json:"facts,omitzero"`
	Forgotten []string `json:"forgotten,omitzero"`
	More      int      `json:"more,omitzero"`
}

// MemoryHeader starts the text of every memory message, so that a
// summary of the conversation can leave memory out.
const MemoryHeader = "[ev memory]"

// IsMemory reports whether text is the text of a memory message.
func IsMemory(text string) bool {
	return strings.HasPrefix(text, MemoryHeader)
}

// SessionFacts returns the session's own facts that are not forgotten,
// in the order they were added.
func (s *State) SessionFacts() []Fact {
	facts := make([]Fact, 0, len(s.memoryOrder))
	for _, id := range s.memoryOrder {
		if f := s.memory[id]; !f.Forgotten && f.Level == LevelSession {
			facts = append(facts, f)
		}
	}
	return facts
}

// AllSessionFacts returns every fact the session ever held, tombstones
// included, in the order they were added.
func (s *State) AllSessionFacts() []Fact {
	facts := make([]Fact, 0, len(s.memoryOrder))
	for _, id := range s.memoryOrder {
		facts = append(facts, s.memory[id])
	}
	return facts
}

// SessionFact returns the session fact with id, forgotten or not.
func (s *State) SessionFact(id string) (Fact, bool) {
	f, ok := s.memory[id]
	return f, ok
}

// Recalled returns the facts the model saw since the last compaction,
// as it saw them, by id: those memory messages showed and those its
// memory calls wrote or found. A fact it saw forgotten is left out.
func (s *State) Recalled() map[string]Fact {
	seen := make(map[string]Fact)
	for _, m := range s.Messages[s.Compact.Start:] {
		switch {
		case m.Memory != nil:
			see(seen, m.Memory.Facts)
			for _, id := range m.Memory.Forgotten {
				delete(seen, id)
			}
		case m.Facts != nil && m.Facts.Memory != nil && !m.Failed:
			see(seen, m.Facts.Memory.Facts)
		}
	}
	return seen
}

// see notes that the model saw facts; a forgotten one it no longer has.
func see(seen map[string]Fact, facts []Fact) {
	for _, f := range facts {
		if f.Forgotten {
			delete(seen, f.ID)
		} else {
			seen[f.ID] = f
		}
	}
}

// remember keeps a session fact a tool call or a memory event
// wrote. A fact moved to another level stays as a tombstone, so that
// its id is never reused in the session.
func (s *State) remember(f Fact) {
	if s.memory == nil {
		s.memory = make(map[string]Fact)
	}
	if _, ok := s.memory[f.ID]; !ok {
		s.memoryOrder = append(s.memoryOrder, f.ID)
	}
	if f.Level != LevelSession {
		f.Forgotten = true
	}
	s.memory[f.ID] = f
}

// rememberCall keeps the session facts of a memory call's result.
func (s *State) rememberCall(m *Message) {
	if m.Failed || m.Facts == nil || m.Facts.Memory == nil ||
		m.Facts.Memory.Action == MemorySearch {
		return
	}
	for _, f := range m.Facts.Memory.Facts {
		// a fact of this session moved elsewhere leaves a tombstone.
		if _, ours := s.memory[f.ID]; f.Level == LevelSession || ours {
			s.remember(f)
		}
	}
}

func (s *State) applyMemory(e Event) error {
	v := e.Memory
	switch {
	case v == nil || v.ID == "":
		return errMemory("missing fact")
	case v.Level == LevelSession && v.Scope != s.Session.ID:
		return errMemory("a session fact of another session")
	case v.Level != LevelSession && s.memory[v.ID].Level != LevelSession:
		// only a move takes a fact of this session elsewhere.
		return errMemory("a fact of another level that was never this session's")
	}
	s.remember(v.Fact)
	return nil
}

type errMemory string

func (e errMemory) Error() string { return string(e) }
