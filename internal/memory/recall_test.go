package memory

import (
	"fmt"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func fact(id, level, text string, age time.Duration) event.Fact {
	return event.Fact{ID: id, Level: level, Text: text, Updated: time.Now().Add(-age)}
}

func ids(facts []event.Fact) string {
	var out []string
	for _, f := range facts {
		out = append(out, f.ID)
	}
	return strings.Join(out, ",")
}

// TestRecallShowsPinnedThenRelevantThenNewest fits the first message in
// its budget and counts the rest.
func TestRecallShowsPinnedThenRelevantThenNewest(t *testing.T) {
	pinned := fact("m0000000001", event.LevelProject, "Never push to main.", time.Hour)
	pinned.Pinned = true
	pool := Pool{Project: project, Facts: []event.Fact{
		fact("m0000000002", event.LevelProject, "The newest fact, unrelated.", 0),
		fact(
			"m0000000003",
			event.LevelMachine,
			"Cargo builds need runtime_shaders here.",
			time.Hour,
		),
		pinned,
	}}
	r := Recall(pool, nil, "why does the cargo build fail?", FirstBudget, false)
	if got := ids(r.Facts); got != "m0000000001,m0000000003,m0000000002" {
		t.Fatalf("order = %s", got)
	}
	r = Recall(pool, nil, "cargo", cost(&pinned)+cost(&pool.Facts[1]), false)
	if got := ids(r.Facts); got != "m0000000001,m0000000003" || r.More != 1 {
		t.Fatalf("within budget: %s, more %d", got, r.More)
	}
	text := Text(r, pool, nil)
	for _, want := range []string{
		event.MemoryHeader, "Project " + project + ":",
		"- m0000000001: Never push to main. (pinned)", "1 more fact is not shown",
	} {
		if !strings.Contains(text, want) {
			t.Fatalf("text lacks %q:\n%s", want, text)
		}
	}
}

// TestRecallTellsChangesOnly shows nothing when nothing changed, then
// the changed and forgotten facts, and later only relevant new facts.
func TestRecallTellsChangesOnly(t *testing.T) {
	a := fact("m00000000aa", event.LevelProject, "Tests run with go test -race.", time.Hour)
	b := fact("m00000000bb", event.LevelSession, "The flaky test is TestWatch.", time.Hour)
	seen := map[string]event.Fact{a.ID: a, b.ID: b}
	pool := Pool{Facts: []event.Fact{a, b}}
	if r := Recall(pool, seen, "anything", FirstBudget, false); len(r.Facts)+len(r.Forgotten) != 0 {
		t.Fatalf("nothing changed, got %+v", r)
	}
	changed := a
	changed.Text = "Tests run with go test -race -count=1."
	unrelated := fact("m00000000cc", event.LevelMachine, "Disk is nearly full.", 0)
	relevant := fact("m00000000dd", event.LevelMachine, "The race detector needs cgo.", 0)
	pool = Pool{Facts: []event.Fact{changed, unrelated, relevant}}
	r := Recall(pool, seen, "the race detector fails", FirstBudget, false)
	if got := ids(r.Facts); got != "m00000000aa,m00000000dd" {
		t.Fatalf("facts = %s", got)
	}
	if len(r.Forgotten) != 1 || r.Forgotten[0] != b.ID || r.More != 1 {
		t.Fatalf("forgotten %v, more %d", r.Forgotten, r.More)
	}
	if text := Text(r, pool, seen); !strings.Contains(text, "-count=1. (changed)") {
		t.Fatalf("a changed fact is not marked:\n%s", text)
	}
}

func TestSearchFindsByWords(t *testing.T) {
	facts := []event.Fact{
		fact("m0000000001", event.LevelProject, "Lint runs golangci-lint v2.", 0),
		fact("m0000000002", event.LevelProject, "Benchmarks need load below 3.", 0),
	}
	if got := ids(Search(facts, "how do benchmarks behave under load", 10)); got != "m0000000002" {
		t.Fatalf("search = %s", got)
	}
	if got := Search(facts, "", 1); len(got) != 1 {
		t.Fatalf("an empty query lists the newest, got %d", len(got))
	}
}

// BenchmarkRecall measures choosing a turn's facts from a full store:
// 200 project, 200 machine, and 100 session facts.
func BenchmarkRecall(b *testing.B) {
	var pool Pool
	for i := range 500 {
		level := []string{event.LevelProject, event.LevelMachine, event.LevelSession}[i%3]
		pool.Facts = append(pool.Facts, fact(
			fmt.Sprintf("m%010x", i),
			level,
			fmt.Sprintf(
				"Fact %d: run the suite %d with make check and watch for flaky test %d.",
				i,
				i,
				i,
			),
			time.Duration(i)*time.Minute,
		))
	}
	b.ReportAllocs()
	for b.Loop() {
		r := Recall(pool, nil, "the check suite is flaky after the refactor", FirstBudget, false)
		_ = Text(r, pool, nil)
	}
}
