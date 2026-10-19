package routine

import (
	"context"
	"encoding/json"
	"fmt"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
)

const project = "github.com/c/ev"

// TestConsolidateTidiesAProject merges duplicates and rewrites a fact as
// its own versions, which a person can revert, and only proposes to
// forget; a second run does not propose the same thing again.
func TestConsolidateTidiesAProject(t *testing.T) {
	store, err := memory.Open(filepath.Join(t.TempDir(), "memory"), "mac")
	if err != nil {
		t.Fatal(err)
	}
	var ids []string
	for _, text := range []string{
		"Run make check before committing.",
		"Commit only after the make check target passes.",
		"the bench thing needs quiet",
		"Old releases were tagged by hand.",
		"Docs live in docs/.",
	} {
		v, err := store.Add(memory.Draft{Level: event.LevelProject, Scope: project, Text: text},
			event.FactSource{}, true)
		if err != nil {
			t.Fatal(err)
		}
		ids = append(ids, v.ID)
	}
	reply := fmt.Sprintf(
		`{"merge":[{"ids":["%s","%s"],"text":"Run make check before every commit.","reason":"same rule"}],
"rewrite":[{"id":"%s","text":"Benchmarks need a quiet machine (load below 3).","reason":"unclear"}],
"forget":[{"id":"%s","reason":"releases are tagged by CI now"}],
"promote":[{"id":"%s","level":"machine","reason":"not a session"}]}`,
		ids[0],
		ids[1],
		ids[2],
		ids[3],
		ids[4],
	)
	c := &Consolidate{
		Store:    store,
		Provider: func() (llm.Provider, error) { return &model{reply: reply}, nil },
	}
	targets, err := c.Targets(context.Background())
	if err != nil || len(targets) != 1 || targets[0].Wait != consolidateWait {
		t.Fatalf("targets = %+v, %v", targets, err)
	}
	data, err := c.Run(context.Background(), targets[0], nil)
	if err != nil {
		t.Fatal(err)
	}
	var done Consolidated
	if err := json.Unmarshal(data, &done); err != nil {
		t.Fatal(err)
	}
	if done != (Consolidated{Merged: 1, Rewritten: 1, Proposed: 1}) {
		t.Fatalf("done = %+v", done)
	}
	facts := store.Facts(event.LevelProject, project, false)
	texts := []string{}
	for _, f := range facts {
		texts = append(texts, f.Text)
	}
	joined := strings.Join(texts, "|")
	if len(facts) != 4 || !strings.Contains(joined, "before every commit") ||
		!strings.Contains(joined, "load below 3") {
		t.Fatalf("facts = %q", texts)
	}
	history := store.History(ids[0])
	last := history[len(history)-1]
	if last.By.Routine != ConsolidateName || last.Reason != "same rule" {
		t.Fatalf("the merge is not marked: %+v", last)
	}
	if gone, _ := store.Get(ids[1]); !gone.Forgotten {
		t.Fatalf("the duplicate stays: %+v", gone)
	}
	if got := store.Replaced([]string{ids[1], ids[2]}); len(got) != 1 || got[ids[1]] != ids[0] {
		t.Fatalf("replaced = %+v", got)
	}
	tidy := store.Tidied([]string{ids[0], ids[2]})
	if len(tidy[ids[0]].Merged) != 1 || tidy[ids[0]].Merged[0] != ids[1] ||
		tidy[ids[2]].Reason != "unclear" {
		t.Fatalf("tidied = %+v", tidy)
	}
	if p := store.Proposals(); len(p) != 1 || p[0].Kind != memory.ProposeForget ||
		p[0].Fact != ids[3] || p[0].Scope != project {
		t.Fatalf("proposals = %+v", p)
	}
	if _, err := store.Decide(store.Proposals()[0].ID, false, "person"); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Run(context.Background(), targets[0], nil); err != nil {
		t.Fatal(err)
	}
	if p := store.Proposals(); len(p) != 0 {
		t.Fatalf("a rejected proposal came back: %+v", p)
	}
}

// TestConsolidateProposesPromotions proposes moving a session fact to
// its project and never changes the session's facts itself.
func TestConsolidateProposesPromotions(t *testing.T) {
	store, err := memory.Open(filepath.Join(t.TempDir(), "memory"), "mac")
	if err != nil {
		t.Fatal(err)
	}
	fact := event.Fact{
		ID: "m0123456789", Level: event.LevelSession, Scope: "s1",
		Text: "Integration tests need docker running.",
	}
	reply := `{"merge":[{"ids":["m0123456789","m0123456789"],"text":"x","reason":"x"}],
"promote":[{"id":"m0123456789","level":"project","reason":"holds for the repo"}]}`
	c := &Consolidate{
		Store: store,
		Sessions: func() []SessionFacts {
			return []SessionFacts{{ID: "s1", Project: project, Facts: []event.Fact{fact}}}
		},
		Provider: func() (llm.Provider, error) { return &model{reply: reply}, nil },
	}
	targets, _ := c.Targets(context.Background())
	if len(targets) != 1 || targets[0].ID != "session-s1" {
		t.Fatalf("targets = %+v", targets)
	}
	if _, err := c.Run(context.Background(), targets[0], nil); err != nil {
		t.Fatal(err)
	}
	p := store.Proposals()
	if len(p) != 1 || p[0].Session != "s1" || p[0].Level != event.LevelProject ||
		p[0].Scope != project {
		t.Fatalf("proposals = %+v", p)
	}
}

// TestConsolidateLeavesWhatItShouldNotTouch skips a merge that names a
// fact twice, a fact a person changed while the model thought, and a
// project another machine tidies.
func TestConsolidateLeavesWhatItShouldNotTouch(t *testing.T) {
	store, err := memory.Open(filepath.Join(t.TempDir(), "memory"), "mac")
	if err != nil {
		t.Fatal(err)
	}
	var ids []string
	for _, text := range []string{
		"Alpha uses tabs.", "Beta runs on Fridays.", "Gamma needs Go.",
		"Delta lives in docs.",
	} {
		v, err := store.Add(memory.Draft{Level: event.LevelProject, Scope: project, Text: text},
			event.FactSource{}, true)
		if err != nil {
			t.Fatal(err)
		}
		ids = append(ids, v.ID)
	}
	reply := fmt.Sprintf(`{"merge":[{"ids":["%s","%s"],"text":"x y z","reason":"twice"}],
"rewrite":[{"id":"%s","text":"Beta runs on Mondays.","reason":"stale"}]}`, ids[0], ids[0], ids[1])
	c := &Consolidate{Store: store, Provider: func() (llm.Provider, error) {
		// a person edits Beta while the model thinks.
		text := "Beta runs on Thursdays."
		if _, err := store.Change(
			ids[1],
			memory.Edit{Text: &text},
			event.FactSource{Client: "p"},
		); err != nil {
			t.Fatal(err)
		}
		return &model{reply: reply}, nil
	}}
	targets, _ := c.Targets(context.Background())
	if len(targets) != 1 {
		t.Fatalf("targets = %+v", targets)
	}
	if _, err := c.Run(context.Background(), targets[0], nil); err != nil {
		t.Fatal(err)
	}
	if a, _ := store.Get(ids[0]); a.Forgotten || a.Text != "Alpha uses tabs." {
		t.Fatalf("a merge of one fact with itself changed it: %+v", a)
	}
	if b, _ := store.Get(ids[1]); b.Text != "Beta runs on Thursdays." {
		t.Fatalf("the person's edit was overwritten: %q", b.Text)
	}
	// a version from a machine whose name sorts first makes it the steward.
	if _, err := store.Put(event.Version{
		Fact: event.Fact{
			ID:    "m0123456789",
			Level: event.LevelProject, Scope: project, Text: "From xps.", Updated: time.Now(),
		},
		Change: event.ChangeAdd, By: event.FactSource{Machine: "air"},
	}); err != nil {
		t.Fatal(err)
	}
	if targets, _ := c.Targets(context.Background()); len(targets) != 0 {
		t.Fatalf("another machine's project is tidied here: %+v", targets)
	}
}
