package routine

import (
	"context"
	"encoding/json"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func at(text string) time.Time {
	t, err := time.ParseInLocation("2006-01-02 15:04", text, time.Local)
	if err != nil {
		panic(err)
	}
	return t
}

// TestSchedulesFindTheirNextRun covers the cron fields and the interval.
func TestSchedulesFindTheirNextRun(t *testing.T) {
	for _, tc := range []struct {
		schedule Schedule
		after    string
		next     string
		describe string
	}{
		// a Friday evening: the next weekday morning is Monday.
		{Schedule{Cron: "0 9 * * 1-5"}, "2026-10-16 18:00", "2026-10-19 09:00", "every weekday at 9:00"},
		{Schedule{Cron: "30 7 * * *"}, "2026-10-19 07:30", "2026-10-20 07:30", "every day at 7:30"},
		{Schedule{Cron: "0 */6 * * *"}, "2026-10-19 07:10", "2026-10-19 12:00", "every 6 hours at :00"},
		{Schedule{Cron: "*/15 * * * *"}, "2026-10-19 07:10", "2026-10-19 07:15", "every 15 minutes"},
		{Schedule{Cron: "0 10 * * mon,thu"}, "2026-10-19 11:00", "2026-10-22 10:00", "every Monday and Thursday at 10:00"},
		{Schedule{Cron: "0 8 1 * *"}, "2026-10-19 11:00", "2026-11-01 08:00", "on day 1 of every month at 8:00"},
		{Schedule{Cron: "0 12 * * 7"}, "2026-10-19 11:00", "2026-10-25 12:00", "every Sunday at 12:00"},
		{Schedule{Cron: "5 4 * 2 *"}, "2026-10-19 11:00", "2027-02-01 04:05", "on cron 5 4 * 2 *"},
		{Schedule{Every: "6h"}, "2026-10-19 11:00", "2026-10-19 17:00", "every 6 hours"},
		{Schedule{Every: "24h"}, "2026-10-19 11:00", "2026-10-20 11:00", "every day"},
	} {
		next, err := tc.schedule.Next(at(tc.after))
		if err != nil {
			t.Errorf("%+v: %v", tc.schedule, err)
			continue
		}
		if !next.Equal(at(tc.next)) {
			t.Errorf("%+v after %s: %s, want %s", tc.schedule, tc.after, next, tc.next)
		}
		if got := tc.schedule.Describe(); got != tc.describe {
			t.Errorf("%+v reads %q, want %q", tc.schedule, got, tc.describe)
		}
	}
}

func TestInvalidSchedulesSayWhy(t *testing.T) {
	for _, s := range []Schedule{
		{},
		{Cron: "0 9 * *"},
		{Cron: "61 9 * * *"},
		{Cron: "0 9 * * fun"},
		{Cron: "0 9 31 2 *"},
		{Every: "1m"},
		{Every: "soon"},
		{Cron: "0 9 * * *", Every: "1h"},
	} {
		if _, err := s.Next(at("2026-10-19 11:00")); err == nil {
			t.Errorf("%+v is accepted", s)
		}
	}
}

func newRuns(t *testing.T, clock *time.Time) (*Runs, *Jobs, *Store, *[]string) {
	t.Helper()
	dir := t.TempDir()
	jobs, err := LoadJobs(filepath.Join(dir, "routines.json"))
	if err != nil {
		t.Fatal(err)
	}
	store := NewStore(filepath.Join(dir, "results"))
	var started []string
	runs := &Runs{
		Jobs:  jobs,
		Store: store,
		Now:   func() time.Time { return *clock },
		Start: func(_ context.Context, job Job) (string, error) {
			started = append(started, job.Name)
			return strings.Repeat("e", 32), nil
		},
	}
	return runs, jobs, store, &started
}

// TestRoutinesRunOncePerSlot runs a weekday routine at its time, once,
// and again the next day; a routine asked to run now runs at once; a
// disabled one never runs.
func TestRoutinesRunOncePerSlot(t *testing.T) {
	clock := at("2026-10-19 08:00")
	runs, jobs, store, started := newRuns(t, &clock)
	ctx := context.Background()
	daily := Job{
		ID: strings.Repeat("a", 32), Name: "Review the queue", Prompt: "Review open PRs",
		Schedule: Schedule{Cron: "0 9 * * 1-5"}, Cwd: t.TempDir(), Enabled: true,
	}
	if _, err := jobs.Put(ctx, daily, clock); err != nil {
		t.Fatal(err)
	}
	scheduler := &Scheduler{
		Routines: []Routine{runs}, Store: store, Budget: 10,
		Retry: 30 * time.Minute, Now: func() time.Time { return clock },
	}
	scheduler.Tick(ctx)
	if len(*started) != 0 {
		t.Fatalf("ran before its time: %v", *started)
	}
	clock = at("2026-10-19 09:00").Add(20 * time.Second)
	scheduler.Tick(ctx)
	scheduler.Tick(ctx)
	if len(*started) != 1 {
		t.Fatalf("at its time it ran %d times", len(*started))
	}
	result, _ := store.Get(JobsName, daily.ID)
	var data RunData
	if err := json.Unmarshal(result.Data, &data); err != nil || data.Session == "" {
		t.Errorf("the run names no session: %s", result.Data)
	}
	if next, _ := runs.Next(daily); !next.Equal(at("2026-10-20 09:00")) {
		t.Errorf("next: %s", next)
	}
	if err := runs.RunNow(daily.ID); err != nil {
		t.Fatal(err)
	}
	scheduler.Tick(ctx)
	if len(*started) != 2 {
		t.Errorf("run now ran %d times in all", len(*started))
	}
	daily.Enabled = false
	if _, err := jobs.Put(ctx, daily, clock); err != nil {
		t.Fatal(err)
	}
	clock = at("2026-10-21 09:01")
	scheduler.Tick(ctx)
	if len(*started) != 2 {
		t.Errorf("a disabled routine ran")
	}
	if err := runs.RunNow(strings.Repeat("b", 32)); err == nil {
		t.Error("ran an unknown routine")
	}
}

// TestRoutinesPersistAndValidate keeps routines across loads and says
// what a routine lacks.
func TestRoutinesPersistAndValidate(t *testing.T) {
	clock := at("2026-10-19 08:00")
	_, jobs, _, _ := newRuns(t, &clock)
	ctx := context.Background()
	job := Job{
		ID: strings.Repeat("a", 32), Name: " Nightly ", Prompt: "Run the slow tests",
		Schedule: Schedule{Cron: "0  2 * * *"}, Cwd: t.TempDir(), Enabled: true,
	}
	saved, err := jobs.Put(ctx, job, clock)
	if err != nil {
		t.Fatal(err)
	}
	if saved.Name != "Nightly" || saved.Schedule.Cron != "0 2 * * *" ||
		!saved.Created.Equal(clock) {
		t.Errorf("saved: %+v", saved)
	}
	again, err := LoadJobs(jobs.path)
	if err != nil {
		t.Fatal(err)
	}
	if list := again.List(); len(list) != 1 || list[0].ID != job.ID {
		t.Fatalf("after a load: %+v", list)
	}
	for name, bad := range map[string]Job{
		"no name":   {ID: job.ID, Prompt: "x", Schedule: job.Schedule, Cwd: job.Cwd},
		"no prompt": {ID: job.ID, Name: "x", Schedule: job.Schedule, Cwd: job.Cwd},
		"no dir":    {ID: job.ID, Name: "x", Prompt: "x", Schedule: job.Schedule, Cwd: "/nope/x"},
		"bad id":    {ID: "x", Name: "x", Prompt: "x", Schedule: job.Schedule, Cwd: job.Cwd},
	} {
		if _, err := jobs.Put(ctx, bad, clock); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
	if err := jobs.Delete(ctx, job.ID); err != nil {
		t.Fatal(err)
	}
	if err := jobs.Delete(ctx, job.ID); err == nil {
		t.Error("deleted twice")
	}
}

func TestSundayIsZeroOrSeven(t *testing.T) {
	for _, cron := range []string{"0 9 * * 0-7", "0 9 * * 1-7"} {
		c, err := parseCron(cron)
		if err != nil {
			t.Fatal(err)
		}
		if !c.dow.set[0] || !c.dow.set[1] || !c.dow.set[6] {
			t.Errorf("%s: %v", cron, c.dow.set)
		}
	}
	c, _ := parseCron("0 9 * * 7")
	if !c.dow.set[0] || c.dow.set[6] {
		t.Errorf("7 alone: %v", c.dow.set)
	}
}
