package routine

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/fsutil"
)

// JobsName names the routine that runs the user's routines, and its
// results: one per routine, naming the session of its last run.
const JobsName = "jobs"

// Job is a routine the user defines: a prompt that runs on a schedule,
// in a directory of this machine, as a session of its own. A routine
// lives on the machine it runs on, so it runs while the machine does,
// whatever client is open.
type Job struct {
	ID        string                `json:"id"`
	Name      string                `json:"name"`
	Prompt    string                `json:"prompt"`
	Schedule  Schedule              `json:"schedule"`
	Trigger   Trigger               `json:"trigger,omitzero"`
	Activated time.Time             `json:"activated,omitzero"`
	Source    *event.WorkflowSource `json:"-"`
	RunID     string                `json:"-"`
	// Cwd is where its sessions run; Repo names the checkout's origin,
	// which the server fills.
	Cwd     string `json:"cwd"`
	Repo    string `json:"repo,omitzero"`
	Model   string `json:"model,omitzero"`
	Effort  string `json:"effort,omitzero"`
	Enabled bool   `json:"enabled"`
	// Created and Updated are the server's; a change of the schedule
	// counts from Updated.
	Created time.Time `json:"created,omitzero"`
	Updated time.Time `json:"updated,omitzero"`
}

// Check reports what makes a routine invalid, in words for its editor.
func (j Job) Check() error {
	switch {
	case !event.ValidID(j.ID):
		return errors.New("a routine needs an id of 32 lowercase hex characters")
	case strings.TrimSpace(j.Name) == "":
		return errors.New("a routine needs a name")
	case len(j.Name) > 80:
		return errors.New("a routine's name has at most 80 characters")
	case strings.TrimSpace(j.Prompt) == "":
		return errors.New("a routine needs a prompt")
	case len(j.Prompt) > 32<<10:
		return errors.New("a routine's prompt has at most 32 KiB")
	}
	if info, err := os.Stat(j.Cwd); err != nil || !info.IsDir() || !filepath.IsAbs(j.Cwd) {
		return fmt.Errorf("%s is not an absolute path of a directory on this machine", j.Cwd)
	}
	return j.Trigger.Check(j.Schedule)
}

// Jobs keeps the user's routines in one file.
type Jobs struct {
	path string

	mu   sync.Mutex
	jobs []Job
}

// LoadJobs reads the routines kept in path.
func LoadJobs(path string) (*Jobs, error) {
	j := &Jobs{path: path}
	data, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return j, nil
	}
	if err != nil {
		return nil, err
	}
	var file struct {
		Routines []Job `json:"routines"`
	}
	if err := json.Unmarshal(data, &file); err != nil {
		return nil, fmt.Errorf("%s: %w", path, err)
	}
	j.jobs = file.Routines
	return j, nil
}

// List returns the routines by name.
func (j *Jobs) List() []Job {
	j.mu.Lock()
	defer j.mu.Unlock()
	out := slices.Clone(j.jobs)
	for i := range out {
		out[i] = cloneJob(out[i])
	}
	slices.SortFunc(out, func(a, b Job) int {
		return cmp.Or(strings.Compare(strings.ToLower(a.Name), strings.ToLower(b.Name)),
			strings.Compare(a.ID, b.ID))
	})
	return out
}

// Get returns one routine.
func (j *Jobs) Get(id string) (Job, bool) {
	j.mu.Lock()
	defer j.mu.Unlock()
	i := slices.IndexFunc(j.jobs, func(job Job) bool { return job.ID == id })
	if i < 0 {
		return Job{}, false
	}
	return cloneJob(j.jobs[i]), true
}

// Put adds a routine or replaces the one with its id, and saves.
func (j *Jobs) Put(ctx context.Context, job Job, now time.Time) (Job, error) {
	job = cloneJob(job)
	job.Trigger.Labels = normalizedLabels(job.Trigger.Labels)
	job.Name, job.Prompt = strings.TrimSpace(job.Name), strings.TrimSpace(job.Prompt)
	job.Schedule.Cron = strings.Join(strings.Fields(job.Schedule.Cron), " ")
	if err := job.Check(); err != nil {
		return Job{}, err
	}
	j.mu.Lock()
	defer j.mu.Unlock()
	job.Updated = now
	i := slices.IndexFunc(j.jobs, func(old Job) bool { return old.ID == job.ID })
	next := slices.Clone(j.jobs)
	if i < 0 {
		job.Created = now
		job.Activated = now
		next = append(next, job)
	} else {
		job.Created = j.jobs[i].Created
		job.Activated = j.jobs[i].Activated
		if triggerChanged(j.jobs[i], job) {
			job.Activated = now
		}
		next[i] = job
	}
	if err := j.saveLocked(ctx, next); err != nil {
		return Job{}, err
	}
	j.jobs = next
	return cloneJob(job), nil
}

// ErrNoJob reports an unknown routine.
var ErrNoJob = errors.New("no such routine")

// Delete removes a routine; its sessions stay.
func (j *Jobs) Delete(ctx context.Context, id string) error {
	j.mu.Lock()
	defer j.mu.Unlock()
	next := slices.DeleteFunc(slices.Clone(j.jobs), func(job Job) bool { return job.ID == id })
	if len(next) == len(j.jobs) {
		return ErrNoJob
	}
	if err := j.saveLocked(ctx, next); err != nil {
		return err
	}
	j.jobs = next
	return nil
}

func (j *Jobs) saveLocked(ctx context.Context, jobs []Job) error {
	data, err := json.MarshalIndent(struct {
		Routines []Job `json:"routines"`
	}{jobs}, "", "  ")
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(j.path), 0o700); err != nil {
		return err
	}
	return fsutil.Replace(ctx, j.path, data)
}

// Runs is the background routine that runs the user's routines when
// they are due: each due slot is a target, so a slot runs once, and a
// routine asked to run now runs at the next look.
type Runs struct {
	Jobs  *Jobs
	Store *Store
	// Start runs a routine as a new session and returns its id.
	Start func(ctx context.Context, job Job) (string, error)
	// Now returns the time; nil means time.Now.
	Now     func() time.Time
	Sources func(context.Context, Job) ([]event.WorkflowSource, error)
	Recover func(context.Context) error
	Active  func(string) bool
	Seen    func(string) bool

	mu      sync.Mutex
	now     map[string]time.Time
	pending map[string]Job
}

// RunData is what a run of a routine stores: the session it started.
type RunData struct {
	Session string `json:"session"`
}

// Name implements Routine.
func (r *Runs) Name() string { return JobsName }

func (r *Runs) clock() time.Time {
	if r.Now != nil {
		return r.Now()
	}
	return time.Now()
}

// RunNow asks for a routine to run at the next look, whatever its
// schedule.
func (r *Runs) RunNow(id string) error {
	job, ok := r.Jobs.Get(id)
	if !ok {
		return ErrNoJob
	}
	if !job.Trigger.Scheduled() {
		return errors.New("event workflows require a real source and cannot run now")
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.now == nil {
		r.now = make(map[string]time.Time)
	}
	r.now[id] = r.clock()
	return nil
}

// Targets lists the routines that are due: asked to run now, or past
// the next time of their schedule, counted from their last run or
// their last change, whichever is later. A routine whose slots passed
// while no server ran runs once, not once per slot.
func (r *Runs) Targets(ctx context.Context) ([]Target, error) {
	failures, err := r.recoverDispatches(ctx)
	if err != nil {
		return nil, err
	}
	now := r.clock()
	var targets []Target
	for _, job := range r.Jobs.List() {
		if failures[job.ID] != nil || (r.Active != nil && r.Active(job.ID)) {
			continue
		}
		if !job.Trigger.Scheduled() {
			targets = append(targets, r.sourceTargets(ctx, job)...)
			continue
		}
		targets = append(targets, r.scheduleTargets(job, now)...)
	}
	return targets, nil
}

func (r *Runs) asked(id string) (time.Time, bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	at, ok := r.now[id]
	return at, ok
}

// Next is when an enabled routine runs next.
func (r *Runs) Next(job Job) (time.Time, bool) {
	if !job.Enabled || !job.Trigger.Scheduled() {
		return time.Time{}, false
	}
	base := job.Updated
	last, err := r.Store.Get(JobsName, job.ID)
	if err != nil {
		return time.Time{}, false
	}
	if last != nil && last.Error != "" && !last.Time.Before(base) {
		if slot, err := time.Parse(time.RFC3339, last.Marker); err == nil {
			return slot, true
		}
	}
	if job.Schedule.At != nil {
		return oneShotNext(job, last)
	}
	if last != nil && last.Time.After(base) {
		base = last.Time
	}
	next, err := job.Schedule.Next(base)
	return next, err == nil
}

// Run starts a session for the routine.
func (r *Runs) Run(ctx context.Context, target Target, _ *Result) (json.RawMessage, error) {
	job, ok := r.Jobs.Get(target.ID)
	if !ok {
		return nil, ErrNoJob
	}
	r.mu.Lock()
	if pending, exists := r.pending[target.ID+"/"+target.Marker]; exists {
		if !job.Enabled || !pending.Activated.Equal(job.Activated) {
			r.mu.Unlock()
			return nil, errors.New(
				"workflow trigger changed before dispatch; waiting for a fresh poll",
			)
		}
		job.Source = pending.Source
	}
	r.mu.Unlock()
	job.RunID = ExecutionID(job.ID, target.Marker)
	session, err := r.Start(ctx, job)
	if err != nil {
		return nil, err
	}
	r.mu.Lock()
	if at, exists := r.now[target.ID]; exists && target.Marker == "now:"+stamp(at) {
		delete(r.now, target.ID)
	}
	delete(r.pending, target.ID+"/"+target.Marker)
	r.mu.Unlock()
	return json.Marshal(RunData{Session: session})
}

func stamp(t time.Time) string { return t.UTC().Format(time.RFC3339Nano) }

func oneShotNext(job Job, last *Result) (time.Time, bool) {
	if last == nil || last.Time.Before(job.Updated) || last.Error != "" {
		return *job.Schedule.At, true
	}
	return time.Time{}, false
}

func (r *Runs) scheduleTargets(job Job, now time.Time) []Target {
	if at, ok := r.asked(job.ID); ok {
		return []Target{{ID: job.ID, Marker: "now:" + stamp(at)}}
	}
	next, ok := r.Next(job)
	if ok && !now.Before(next) {
		return []Target{{ID: job.ID, Marker: stamp(next)}}
	}
	return nil
}
