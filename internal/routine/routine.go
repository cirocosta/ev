// Package routine runs work on its own, in the background of a server:
// labelling sessions now, and later reports such as disk cleanups or
// code reviews. A routine names its targets with a marker that changes
// when the target does; the scheduler runs a target again only after its
// marker changed, no more often than a wait allows, and within a budget
// of runs per hour.
package routine

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sync"
	"sync/atomic"
	"time"

	"github.com/cirocosta/ev/internal/fsutil"
)

// Routine is work the scheduler runs on targets, such as sessions.
type Routine interface {
	// Name identifies the routine and its results, such as "label".
	Name() string
	// Targets lists what the routine works on now.
	Targets(ctx context.Context) ([]Target, error)
	// Run works on target, given the previous result, if any, and returns
	// the new data.
	Run(ctx context.Context, target Target, previous *Result) (json.RawMessage, error)
}

// Target is one thing a routine works on.
type Target struct {
	// ID names the target, such as a session id.
	ID string
	// Marker changes when the target changes, such as the size of a log.
	Marker string
	// Wait is the least time between two runs on the target when it is
	// longer than the scheduler's, for work that needs to run rarely.
	Wait time.Duration
}

// Result is what one run of a routine produced for a target.
type Result struct {
	Routine string          `json:"routine"`
	Target  string          `json:"target"`
	Marker  string          `json:"marker"`
	Time    time.Time       `json:"time"`
	Data    json.RawMessage `json:"data,omitzero"`
	// Error tells why the run failed; Data keeps the last good data.
	Error string `json:"error,omitzero"`
}

// Store keeps the last result of each routine and target as a file:
// dir/<routine>/<target>.json. It is the only writer of its files, so it
// remembers what it read or wrote, absent results included, and reads a
// file at most once.
type Store struct {
	dir string

	mu      sync.Mutex
	results map[string]*Result
	// version counts the results put.
	version atomic.Uint64
}

// NewStore returns a store of results under dir.
func NewStore(dir string) *Store {
	return &Store{dir: dir, results: make(map[string]*Result)}
}

func (s *Store) path(routine, target string) string {
	return filepath.Join(s.dir, routine, target+".json")
}

// Get returns the last result of routine for target, or nil. Callers
// must not change the result.
func (s *Store) Get(routine, target string) (*Result, error) {
	path := s.path(routine, target)
	s.mu.Lock()
	result, ok := s.results[path]
	s.mu.Unlock()
	if ok {
		return result, nil
	}
	result, err := read(path)
	if err != nil {
		return nil, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	// a Put while the file was read wins.
	if now, ok := s.results[path]; ok {
		return now, nil
	}
	s.results[path] = result
	return result, nil
}

func read(path string) (*Result, error) {
	data, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var result Result
	if err := json.Unmarshal(data, &result); err != nil {
		return nil, fmt.Errorf("%s: %w", path, err)
	}
	return &result, nil
}

// Put replaces the result of its routine and target.
func (s *Store) Put(ctx context.Context, result Result) error {
	path := s.path(result.Routine, result.Target)
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	data, err := json.Marshal(result)
	if err != nil {
		return err
	}
	if err := fsutil.Replace(ctx, path, data); err != nil {
		return err
	}
	s.mu.Lock()
	s.results[path] = &result
	s.mu.Unlock()
	s.version.Add(1)
	return nil
}

// Version changes whenever a result is put, so that what was made of
// the results is current while it holds.
func (s *Store) Version() uint64 {
	return s.version.Load()
}

// Scheduler runs routines on their targets, one run at a time.
type Scheduler struct {
	Routines []Routine
	Store    *Store
	// Every is how often the scheduler looks for work.
	Every time.Duration
	// Wait is the least time between two runs on one target, so a busy
	// session is not labelled on every event.
	Wait time.Duration
	// Retry is the least time before a failed run is tried again on a
	// target that did not change.
	Retry time.Duration
	// Budget limits the runs of all routines in any hour.
	Budget int
	// Policy selects current enablement and hourly budget outside the scheduler lock.
	Policy func() (enabled bool, budget int)
	// Now returns the time; nil means time.Now.
	Now func() time.Time
	// Report receives errors that no result records, such as a target
	// listing that failed; nil drops them.
	Report func(error)
	// Done, when set, hears of each result once it is stored.
	Done func(Result)

	mu   sync.Mutex
	runs []time.Time
	wake chan struct{}
	once sync.Once
	// slot lets one run at a time call a model, scheduled or asked for.
	slot     chan struct{}
	slotOnce sync.Once
	// refreshes are the label refreshes asked for, by session id.
	refreshes map[string]*refresh
	// life is the context of Run, which refreshes end with.
	life context.Context
}

// Wake asks the scheduler to look for work now rather than at its next
// tick, as when a target just changed. It never blocks.
func (s *Scheduler) Wake() {
	select {
	case s.wakes() <- struct{}{}:
	default:
	}
}

func (s *Scheduler) wakes() chan struct{} {
	s.once.Do(func() { s.wake = make(chan struct{}, 1) })
	return s.wake
}

// Run looks for work every s.Every until ctx ends.
func (s *Scheduler) Run(ctx context.Context) {
	s.mu.Lock()
	s.life = ctx
	s.mu.Unlock()
	ticker := time.NewTicker(s.Every)
	defer ticker.Stop()
	for {
		s.Tick(ctx)
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		case <-s.wakes():
		}
	}
}

// Tick runs every routine on the targets that are due, in order, until
// the budget runs out or ctx ends.
func (s *Scheduler) Tick(ctx context.Context) {
	if enabled, _ := s.policy(); !enabled {
		return
	}
	for _, r := range s.Routines {
		if !s.tick(ctx, r) {
			return
		}
	}
}

// tick runs r on its due targets and reports whether the scheduler may
// go on, which it may not once the budget or ctx ends.
func (s *Scheduler) tick(ctx context.Context, r Routine) bool {
	targets, err := r.Targets(ctx)
	if err != nil {
		s.report(fmt.Errorf("routine %s: %w", r.Name(), err))
		return true
	}
	for _, target := range targets {
		if !s.runDue(ctx, r, target) {
			return false
		}
	}
	return true
}

// runDue runs r on target when it is due, holding the slot so that a
// refresh in between is seen; it reports whether the tick may go on.
func (s *Scheduler) runDue(ctx context.Context, r Routine, target Target) bool {
	if !s.acquire(ctx) {
		return false
	}
	defer s.release()
	if enabled, _ := s.policy(); !enabled {
		return false
	}
	previous, err := s.Store.Get(r.Name(), target.ID)
	if err != nil {
		s.report(err)
		return true
	}
	if !s.due(target, previous) {
		return true
	}
	// companions charge only new inference, not recovery of a durable reply.
	if _, companion := r.(*Label); !companion && !s.spend() {
		return false
	}
	// later companions may have paid replies to publish even when inference is capped.
	_, _ = s.run(ctx, r, target, previous)
	return true
}

func (s *Scheduler) slots() chan struct{} {
	s.slotOnce.Do(func() { s.slot = make(chan struct{}, 1) })
	return s.slot
}

// acquire waits for the slot, or for ctx to end.
func (s *Scheduler) acquire(ctx context.Context) bool {
	if ctx.Err() != nil {
		return false
	}
	select {
	case s.slots() <- struct{}{}:
		return true
	case <-ctx.Done():
		return false
	}
}

func (s *Scheduler) release() { <-s.slots() }

func (s *Scheduler) now() time.Time {
	if s.Now != nil {
		return s.Now()
	}
	return time.Now()
}

func (s *Scheduler) report(err error) {
	if s.Report != nil {
		s.Report(err)
	}
}

// due reports whether target should run, given its previous result.
func (s *Scheduler) due(target Target, previous *Result) bool {
	if previous == nil {
		return true
	}
	since := s.now().Sub(previous.Time)
	if previous.Marker == target.Marker {
		return previous.Error != "" && since >= s.Retry
	}
	return since >= max(s.Wait, target.Wait)
}

// policy reads mutable configuration without holding the scheduler mutex.
func (s *Scheduler) policy() (bool, int) {
	if s.Policy != nil {
		return s.Policy()
	}
	return true, s.Budget
}

// spend takes one run from the current hourly budget.
func (s *Scheduler) spend() bool {
	enabled, budget := s.policy()
	if !enabled {
		return false
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	now := s.now()
	kept := s.runs[:0]
	for _, t := range s.runs {
		if now.Sub(t) < time.Hour {
			kept = append(kept, t)
		}
	}
	s.runs = kept
	if len(s.runs) >= budget {
		return false
	}
	s.runs = append(s.runs, now)
	return true
}

func (s *Scheduler) complete(
	ctx context.Context,
	r Routine,
	target Target,
	previous *Result,
) (json.RawMessage, error) {
	if label, ok := r.(*Label); ok {
		return label.observe(ctx, target.ID, s.spend)
	}
	return r.Run(ctx, target, previous)
}

func (s *Scheduler) run(
	ctx context.Context,
	r Routine,
	target Target,
	previous *Result,
) (Result, error) {
	result := Result{
		Routine: r.Name(),
		Target:  target.ID,
		Marker:  target.Marker,
		Time:    s.now(),
	}
	data, err := s.complete(ctx, r, target, previous)
	switch {
	case ctx.Err() != nil:
		// cancellation must not replace the last result.
		return Result{}, ctx.Err()
	case err != nil:
		result.Error = err.Error()
		if previous != nil {
			result.Data = previous.Data
		}
	default:
		result.Data = data
	}
	if putErr := s.Store.Put(ctx, result); putErr != nil {
		s.report(putErr)
		return Result{}, putErr
	}
	if s.Done != nil {
		s.Done(result)
	}
	return result, err
}
