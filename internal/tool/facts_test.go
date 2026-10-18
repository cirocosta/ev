package tool

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestShellFacts(t *testing.T) {
	s, _ := newSet(t)
	r := result(t, s, "shell", `{"action":"run","command":"printf 'a\\nb\\nc'; exit 2"}`)
	f := r.Facts.Shell
	if r.Failed || f == nil || f.ID != "sh1" || f.ExitCode == nil || *f.ExitCode != 2 ||
		f.Background || f.OutputBytes != 5 || f.OutputLines != 3 || f.Truncated {
		t.Fatalf("facts = %+v", f)
	}
	r = result(t, s, "shell", `{"action":"run","command":"sleep 0.3","yield_ms":50}`)
	if f = r.Facts.Shell; f.ExitCode != nil || !f.Background || f.ID != "sh2" {
		t.Fatalf("background facts = %+v", f)
	}
	r = result(t, s, "shell", `{"action":"poll","id":"sh2","yield_ms":5000}`)
	if f = r.Facts.Shell; f.ExitCode == nil || f.Background || f.DurationMS < 300 {
		t.Fatalf("poll facts = %+v", f)
	}
	r = result(t, s, "shell", `{"action":"run","command":"head -c 70000 /dev/zero | tr '\\0' a"}`)
	if f = r.Facts.Shell; !f.Truncated || f.OutputBytes != 70000 || f.OutputLines != 1 {
		t.Fatalf("long output facts = %+v", f)
	}
	if r := result(t, s, "shell", `{"action":"list"}`); r.Facts != nil {
		t.Fatalf("list facts = %+v", r.Facts)
	}
}

func TestEditFacts(t *testing.T) {
	s, dir := newSet(t)
	path := filepath.Join(dir, "a.txt")
	steps := []struct {
		tool, args string
		want       event.EditFacts
	}{
		{
			"write_file", `{"path":"a.txt","content":"one\ntwo\nthree\n"}`,
			event.EditFacts{Path: path, Added: 3, Created: true},
		},
		{
			"edit_file", `{"path":"a.txt","old_string":"two","new_string":"2\n2b"}`,
			event.EditFacts{Path: path, Added: 2, Removed: 1},
		},
		{
			"write_file", `{"path":"a.txt","content":"one\nthree\n"}`,
			event.EditFacts{Path: path, Removed: 2},
		},
	}
	last := ""
	for _, step := range steps {
		r := result(t, s, step.tool, step.args)
		if r.Failed || r.Facts == nil || r.Facts.Edit == nil {
			t.Fatalf("%s %s: %+v, facts %+v", step.tool, step.args, r, r.Facts)
		}
		got := *r.Facts.Edit
		// each change starts from the version the one before left.
		if got.BeforeHash != last && !got.Created || got.AfterHash == got.BeforeHash {
			t.Fatalf("%s: hashes %s to %s after %s", step.args, got.BeforeHash, got.AfterHash, last)
		}
		if !got.Created && Hash(got.Before) != got.BeforeHash {
			t.Fatalf("%s: before %q does not match its hash", step.args, got.Before)
		}
		last = got.AfterHash
		got.BeforeHash, got.AfterHash, got.Before = "", "", ""
		if got != step.want {
			t.Fatalf("%s %s: facts %+v, want %+v", step.tool, step.args, got, step.want)
		}
	}
	if r := result(
		t,
		s,
		"edit_file",
		`{"path":"a.txt","old_string":"x","new_string":"y"}`,
	); r.Facts != nil {
		t.Fatalf("failed edit facts = %+v", r.Facts)
	}
}

func TestLineChanges(t *testing.T) {
	for _, c := range []struct {
		before, after  string
		added, removed int
	}{
		{"", "", 0, 0},
		{"a\nb\n", "a\nb\n", 0, 0},
		{"a\nb\nc\n", "a\nx\nc\n", 1, 1},
		{"a\nb\nc\nd\n", "b\na\nd\nc\n", 2, 2},
		{"a\nb", "a\nb\n", 1, 1},
		{"a\n", "", 0, 1},
	} {
		added, removed := changes(editScript(splitLines(c.before), splitLines(c.after)))
		if added != c.added || removed != c.removed {
			t.Errorf("%q to %q: +%d -%d, want +%d -%d",
				c.before, c.after, added, removed, c.added, c.removed)
		}
	}
}

func TestReadFacts(t *testing.T) {
	s, dir := newSet(t)
	path := filepath.Join(dir, "a.txt")
	if err := os.WriteFile(path, []byte(strings.Repeat("x\n", 10)), 0o600); err != nil {
		t.Fatal(err)
	}
	for args, want := range map[string]event.ReadFacts{
		`{"path":"a.txt"}`: {Path: path, Start: 1, End: 10, Total: 10},
		`{"path":"a.txt","start_line":3,"line_count":4}`: {Path: path, Start: 3, End: 6, Total: 10},
		`{"path":"a.txt","start_line":20}`:               {Path: path, Start: 20, Total: 10},
	} {
		r := result(t, s, "read_file", args)
		if r.Facts == nil || r.Facts.Read == nil || *r.Facts.Read != want {
			t.Fatalf("%s: facts %+v, want %+v", args, r.Facts, want)
		}
	}
}

func TestSearchFacts(t *testing.T) {
	s, dir := newSet(t)
	for path, content := range map[string]string{
		"a.go":   "TODO\nTODO\n",
		"b/c.go": "TODO\n",
		"d.md":   "nothing\n",
	} {
		path = filepath.Join(dir, path)
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	for _, c := range []struct {
		tool, args string
		want       event.SearchFacts
	}{
		{"grep_files", `{"query":"TODO"}`, event.SearchFacts{Matches: 3, Files: 2}},
		{
			"grep_files", `{"query":"TODO","limit":2}`,
			event.SearchFacts{Matches: 2, Files: 1, Limited: true},
		},
		{"grep_files", `{"query":"nope"}`, event.SearchFacts{}},
		{"glob_files", `{"pattern":"*.go"}`, event.SearchFacts{Matches: 2, Files: 2}},
	} {
		r := result(t, s, c.tool, c.args)
		if r.Facts == nil || r.Facts.Search == nil || *r.Facts.Search != c.want {
			t.Fatalf("%s %s: facts %+v, want %+v", c.tool, c.args, r.Facts, c.want)
		}
	}
}

func TestSubagentFailureKeepsItsFacts(t *testing.T) {
	facts := &event.Facts{Subagent: &event.SubagentFacts{Child: "abc", Status: event.Failed}}
	runner := &fakeSubagents{result: "subagent abc: failed", failed: true, facts: facts}
	r := result(t, newSubagentSet(t, runner), SubagentTool, `{"task":"t"}`)
	if !r.Failed || r.Facts != facts {
		t.Fatalf("result = %+v", r)
	}
}

func TestTestFacts(t *testing.T) {
	s, dir := newSet(t)
	// a stand-in go that prints what go test -v prints
	script := "#!/bin/sh\nprintf '=== RUN   TestA\\n--- PASS: TestA (0.00s)\\n" +
		"=== RUN   TestB\\n    b_test.go:3: no\\n--- FAIL: TestB (0.01s)\\nFAIL\\n" +
		"FAIL\\tx/a\\t0.1s\\n'\nexit 1\n"
	if err := os.WriteFile(filepath.Join(dir, "go"), []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	r := result(t, s, "shell", `{"action":"run","command":"./go test -v ./..."}`)
	if r.Facts == nil || r.Facts.Shell == nil || r.Facts.Tests == nil {
		t.Fatalf("facts = %+v, text %s", r.Facts, r.Text)
	}
	f := r.Facts.Tests
	if f.Runner != "go" || f.Totals != (event.TestTotals{Tests: 2, Passed: 1, Failed: 1}) ||
		f.Files[0].Cases[1].Location != "b_test.go:3" {
		t.Fatalf("tests = %+v", f)
	}
	if strings.Contains(r.Text, "cases") {
		t.Fatalf("the model sees the facts: %s", r.Text)
	}
	if r := result(t, s, "shell", `{"action":"run","command":"./go vet"}`); r.Facts.Tests != nil {
		t.Fatalf("go vet tests = %+v", r.Facts.Tests)
	}
}
