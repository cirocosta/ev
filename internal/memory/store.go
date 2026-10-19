package memory

import (
	"bytes"
	"cmp"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/repo"
)

// watchBuffer is how many versions a slow watcher may fall behind before
// it is dropped and has to watch again.
const watchBuffer = 256

// keyFor is how long the project key of a directory is reused.
const keyFor = time.Minute

// maxLine bounds one version in a file.
const maxLine = 64 << 10

// Store keeps the machine and project facts of a server. Every version
// is kept, appended to machine.jsonl or to projects/<key hash>.jsonl
// under dir, and loaded at start; reads never touch the disk. Its
// methods are safe for concurrent use.
type Store struct {
	dir string
	// Machine names this machine in versions it writes.
	Machine string
	// Now returns the time; nil means time.Now.
	Now func() time.Time

	mu       sync.Mutex
	versions []event.Version
	// latest indexes the newest version of each fact in versions.
	latest map[string]int
	// clock is the newest time of any version, so that a new version
	// is always newer than every version it could supersede.
	clock    time.Time
	watchers map[*Watcher]struct{}
	keys     map[string]keyEntry
	// digests sum each project's versions, and known holds the key of
	// every version, so that a merge stores each version once.
	digests map[string]*digest
	known   map[string]bool
	// proposals holds the latest state of each consolidation proposal.
	proposals []Proposal
	// Epoch names this load of the store: sequence numbers count the
	// versions of one load, so a client that sees another epoch lists
	// the facts again rather than watching from its old number.
	Epoch string
}

type keyEntry struct {
	key string
	at  time.Time
}

// Open loads the store under dir, creating dir when needed. A torn last
// line, from a crash, is skipped.
func Open(dir, machine string) (*Store, error) {
	if err := os.MkdirAll(filepath.Join(dir, "projects"), 0o700); err != nil {
		return nil, err
	}
	s := &Store{
		dir: dir, Machine: machine,
		latest:   make(map[string]int),
		watchers: make(map[*Watcher]struct{}),
		keys:     make(map[string]keyEntry),
		digests:  make(map[string]*digest),
		known:    make(map[string]bool),
		Epoch:    strconv.FormatInt(time.Now().UnixNano(), 36),
	}
	files, err := filepath.Glob(filepath.Join(dir, "projects", "*.jsonl"))
	if err != nil {
		return nil, err
	}
	var loaded []event.Version
	for _, path := range append([]string{filepath.Join(dir, "machine.jsonl")}, files...) {
		versions, err := readVersions(path)
		if err != nil {
			return nil, err
		}
		loaded = append(loaded, versions...)
	}
	for _, v := range loaded {
		if !s.known[versionKey(v)] {
			s.addLocked(v)
		}
	}
	return s, s.loadProposals()
}

// readVersions reads the versions of a file in the order they were
// written.
func readVersions(path string) ([]event.Version, error) {
	lines, err := readLines(path)
	if err != nil {
		return nil, err
	}
	var out []event.Version
	for _, line := range lines {
		var v event.Version
		if json.Unmarshal(line, &v) == nil && ValidID(v.ID) && v.Level != "" {
			v.Seq = 0
			out = append(out, v)
		}
	}
	return out, nil
}

// readLines reads the lines of a JSON lines file, none when it is
// missing, and cuts a torn last line, from a crash, so that the next
// line written starts a line of its own.
func readLines(path string) ([][]byte, error) {
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	whole := bytes.LastIndexByte(data, '\n') + 1
	if whole < len(data) {
		if err := os.Truncate(path, int64(whole)); err != nil {
			return nil, err
		}
	}
	var lines [][]byte
	for line := range bytes.Lines(data[:whole]) {
		if len(line) <= maxLine {
			lines = append(lines, bytes.TrimSuffix(line, []byte("\n")))
		}
	}
	return lines, nil
}

func (s *Store) now() time.Time {
	if s.Now != nil {
		return s.Now()
	}
	return time.Now()
}

// tick returns the time of a new version.
func (s *Store) tickLocked() time.Time {
	s.clock = After(s.clock, s.now())
	return s.clock
}

// newer reports whether version a supersedes b: it is later, or as late
// and written by a machine whose name sorts after, so that every server
// picks the same version.
func newer(a, b event.Version) bool {
	if c := a.Updated.Compare(b.Updated); c != 0 {
		return c > 0
	}
	return cmp.Or(
		strings.Compare(a.By.Machine, b.By.Machine),
		strings.Compare(a.Change, b.Change),
	) > 0
}

// addLocked indexes v, which is already on disk, and tells watchers.
func (s *Store) addLocked(v event.Version) event.Version {
	v.Seq = uint64(len(s.versions)) + 1
	s.versions = append(s.versions, v)
	s.known[versionKey(v)] = true
	if v.Level == event.LevelProject {
		d := s.digests[v.Scope]
		if d == nil {
			d = &digest{}
			s.digests[v.Scope] = d
		}
		d.add(v)
	}
	if i, ok := s.latest[v.ID]; !ok || newer(v, s.versions[i]) {
		s.latest[v.ID] = len(s.versions) - 1
	}
	if v.Updated.After(s.clock) {
		s.clock = v.Updated
	}
	for w := range s.watchers {
		select {
		case w.c <- v:
		default:
			s.dropLocked(w)
		}
	}
	return v
}

// writeLocked appends versions to their files and indexes them.
func (s *Store) writeLocked(versions ...event.Version) ([]event.Version, error) {
	for _, v := range versions {
		if err := s.appendFile(v); err != nil {
			return nil, err
		}
	}
	out := make([]event.Version, len(versions))
	for i, v := range versions {
		out[i] = s.addLocked(v)
	}
	return out, nil
}

func (s *Store) appendFile(v event.Version) error {
	path, err := s.path(v.Fact)
	if err != nil {
		return err
	}
	v.Seq = 0
	line, err := json.Marshal(v)
	if err != nil {
		return err
	}
	file, err := os.OpenFile(path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	_, err = file.Write(append(line, '\n'))
	return errors.Join(err, file.Close())
}

// path is the file that holds a fact's versions.
func (s *Store) path(f event.Fact) (string, error) {
	switch {
	case f.Level == event.LevelMachine:
		return filepath.Join(s.dir, "machine.jsonl"), nil
	case f.Level == event.LevelProject && f.Scope != "":
		sum := sha256.Sum256([]byte(f.Scope))
		return filepath.Join(s.dir, "projects", hex.EncodeToString(sum[:8])+".jsonl"), nil
	}
	return "", fmt.Errorf("the store holds machine and project facts, not %s facts", f.Level)
}

// Add stores a new machine or project fact. Unless force is set, a fact
// close to one its scope holds is refused with *Similar.
func (s *Store) Add(d Draft, by event.FactSource, force bool) (event.Version, error) {
	if d.Level == event.LevelMachine {
		d.Scope = ""
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	by.Machine = s.Machine
	v, err := New(d, by, s.now())
	if err != nil {
		return v, err
	}
	if _, err := s.path(v.Fact); err != nil {
		return v, err
	}
	facts := s.factsLocked(v.Level, v.Scope, false)
	if len(facts) >= MaxFacts {
		return v, fmt.Errorf(
			"this %s holds %d facts; forget or merge some first",
			v.Level,
			MaxFacts,
		)
	}
	if similar, ok := FindSimilar(facts, v.Text, ""); ok && !force {
		return v, &Similar{Fact: similar}
	}
	for s.hasLocked(v.ID) {
		v.ID = NewID()
	}
	v.Created = s.tickLocked()
	v.Updated, v.Verified = v.Created, v.Created
	out, err := s.writeLocked(v)
	if err != nil {
		return v, err
	}
	return out[0], nil
}

func (s *Store) hasLocked(id string) bool {
	_, ok := s.latest[id]
	return ok
}

// Change applies e to the fact with id. A move between the machine and a
// project writes a tombstone where the fact was and the fact where it
// goes; a move to a session is the caller's to finish, with the
// tombstone returned here as the last version.
func (s *Store) Change(id string, e Edit, by event.FactSource) ([]event.Version, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	by.Machine = s.Machine
	f, ok := s.getLocked(id)
	if !ok {
		return nil, ErrNotFound
	}
	if s.movedOutLocked(id) {
		return nil, errMovedOut
	}
	switch {
	case e.Level == event.LevelMachine:
		e.Scope = ""
	case e.Level == event.LevelProject && e.Scope == "":
		return nil, errors.New("a project fact needs its project's key as its scope")
	}
	v, err := Apply(f, e, by, s.tickLocked())
	if err != nil {
		return nil, err
	}
	if v.Text != f.Text && !v.Forgotten {
		if similar, ok := FindSimilar(s.factsLocked(v.Level, v.Scope, false), v.Text, id); ok {
			return nil, &Similar{Fact: similar}
		}
	}
	return s.placeLocked(f, v)
}

// Revert writes a version of the fact with id that restores the version
// written at updated.
func (s *Store) Revert(id string, updated time.Time, by event.FactSource) ([]event.Version, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	by.Machine = s.Machine
	f, ok := s.getLocked(id)
	if !ok {
		return nil, ErrNotFound
	}
	if s.movedOutLocked(id) {
		return nil, errMovedOut
	}
	for _, old := range s.historyLocked(id) {
		if old.Updated.Equal(updated) {
			return s.placeLocked(f, Revert(f, old, by, s.tickLocked()))
		}
	}
	return nil, fmt.Errorf(
		"fact %s has no version written at %s",
		id,
		updated.Format(time.RFC3339Nano),
	)
}

var errMovedOut = errors.New("the fact moved to a session; change it there")

// movedOutLocked reports whether the store's fact with id is the
// tombstone of a move into a session, which now holds the fact.
func (s *Store) movedOutLocked(id string) bool {
	v := s.versions[s.latest[id]]
	return v.Forgotten && v.Change == event.ChangeMove
}

// placeLocked writes v, the new version of f, and when v leaves f's
// file, a tombstone there first.
func (s *Store) placeLocked(f event.Fact, v event.Version) ([]event.Version, error) {
	if v.Level == f.Level && v.Scope == f.Scope {
		return s.writeLocked(v)
	}
	if v.Level != event.LevelSession && len(s.factsLocked(v.Level, v.Scope, false)) >= MaxFacts {
		return nil, fmt.Errorf(
			"that %s holds %d facts; forget or merge some first",
			v.Level,
			MaxFacts,
		)
	}
	tomb := v
	tomb.Level, tomb.Scope, tomb.Forgotten = f.Level, f.Scope, true
	if v.Level == event.LevelSession {
		return s.writeLocked(tomb)
	}
	v.Updated = s.tickLocked()
	return s.writeLocked(tomb, v)
}

// Put stores a version written elsewhere, such as a session fact moved
// here, unless the store has it.
func (s *Store) Put(v event.Version) (event.Version, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, err := s.path(v.Fact); err != nil {
		return v, err
	}
	if !ValidID(v.ID) {
		return v, fmt.Errorf("%q is not a fact id", v.ID)
	}
	if i, ok := s.latest[v.ID]; ok && !newer(v, s.versions[i]) {
		return s.versions[i], nil
	}
	out, err := s.writeLocked(v)
	if err != nil {
		return v, err
	}
	return out[0], nil
}

// Get returns the fact with id, forgotten or not.
func (s *Store) Get(id string) (event.Fact, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.getLocked(id)
}

func (s *Store) getLocked(id string) (event.Fact, bool) {
	i, ok := s.latest[id]
	if !ok {
		return event.Fact{}, false
	}
	return s.versions[i].Fact, true
}

// Facts returns the facts of a level and scope, pinned first, then the
// most recently updated; forgotten ones only when all is set.
func (s *Store) Facts(level, scope string, all bool) []event.Fact {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.factsLocked(level, scope, all)
}

func (s *Store) factsLocked(level, scope string, all bool) []event.Fact {
	var out []event.Fact
	for _, i := range s.latest {
		f := s.versions[i].Fact
		if f.Level == level && (level == event.LevelMachine || f.Scope == scope) &&
			(all || !f.Forgotten) {
			out = append(out, f)
		}
	}
	Sort(out)
	return out
}

// Sort orders facts pinned first, then the most recently updated.
func Sort(facts []event.Fact) {
	slices.SortFunc(facts, func(a, b event.Fact) int {
		if a.Pinned != b.Pinned {
			if a.Pinned {
				return -1
			}
			return 1
		}
		return cmp.Or(b.Updated.Compare(a.Updated), strings.Compare(a.ID, b.ID))
	})
}

// Tidy is a routine's last change of a fact: why, and the facts it
// forgot by merging them into this one, which an undo brings back.
type Tidy struct {
	Reason string   `json:"reason"`
	Merged []string `json:"merged,omitzero"`
}

// Tidied returns, for each fact of ids whose newest version a routine
// wrote, that change, so that a client can show it and undo it.
func (s *Store) Tidied(ids []string) map[string]Tidy {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make(map[string]Tidy)
	for _, id := range ids {
		i, ok := s.latest[id]
		if v := s.versions[i]; ok && v.By.Routine != "" && !v.Forgotten {
			out[id] = Tidy{Reason: cmp.Or(v.Reason, v.Change)}
		}
	}
	for id, i := range s.latest {
		v := s.versions[i]
		into, merged := strings.CutPrefix(v.Reason, MergedInto)
		if t, ok := out[into]; ok && merged && v.Forgotten && v.By.Routine != "" {
			t.Merged = append(t.Merged, id)
			out[into] = t
		}
	}
	return out
}

// Replaced returns, for each fact of ids that a routine forgot by
// merging it into another, the fact it went into.
func (s *Store) Replaced(ids []string) map[string]string {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make(map[string]string)
	for _, id := range ids {
		i, ok := s.latest[id]
		if !ok {
			continue
		}
		v := s.versions[i]
		if into, merged := strings.CutPrefix(v.Reason, MergedInto); merged && v.Forgotten &&
			v.By.Routine != "" {
			out[id] = into
		}
	}
	return out
}

// MergedInto starts the reason of a fact that a merge forgot.
const MergedInto = "merged into "

// History returns every version of the fact with id, oldest first.
func (s *Store) History(id string) []event.Version {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.historyLocked(id)
}

func (s *Store) historyLocked(id string) []event.Version {
	var out []event.Version
	for _, v := range s.versions {
		if v.ID == id {
			out = append(out, v)
		}
	}
	slices.SortStableFunc(out, func(a, b event.Version) int { return a.Updated.Compare(b.Updated) })
	return out
}

// Seq is the sequence number of the newest version.
func (s *Store) Seq() uint64 {
	s.mu.Lock()
	defer s.mu.Unlock()
	return uint64(len(s.versions))
}

// Project returns the project key of dir, reusing a lookup for a minute.
func (s *Store) Project(dir string) string {
	s.mu.Lock()
	entry, ok := s.keys[dir]
	s.mu.Unlock()
	if ok && s.now().Sub(entry.at) < keyFor {
		return entry.key
	}
	key := repo.Key(dir)
	s.mu.Lock()
	s.keys[dir] = keyEntry{key: key, at: s.now()}
	s.mu.Unlock()
	return key
}

// Watcher receives the versions a store writes after a sequence number.
type Watcher struct {
	// Replay holds the versions written before the watch started.
	Replay []event.Version
	// C delivers later versions; it closes when the watcher falls behind
	// or is closed.
	C <-chan event.Version
	c chan event.Version
	s *Store
}

// Watch returns the versions after seq and a watcher of new ones.
func (s *Store) Watch(seq uint64) *Watcher {
	s.mu.Lock()
	defer s.mu.Unlock()
	c := make(chan event.Version, watchBuffer)
	w := &Watcher{C: c, c: c, s: s}
	if seq < uint64(len(s.versions)) {
		w.Replay = slices.Clone(s.versions[seq:])
	}
	s.watchers[w] = struct{}{}
	return w
}

// Close stops the watcher.
func (w *Watcher) Close() {
	w.s.mu.Lock()
	defer w.s.mu.Unlock()
	w.s.dropLocked(w)
}

func (s *Store) dropLocked(w *Watcher) {
	if _, ok := s.watchers[w]; ok {
		delete(s.watchers, w)
		close(w.c)
	}
}
