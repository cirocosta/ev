package tool

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
)

func newSet(t *testing.T) (*Set, string) {
	t.Helper()
	dir := t.TempDir()
	shells := shell.New(os.Environ())
	t.Cleanup(shells.Close)
	return New(dir, shells, nil), dir
}

func run(t *testing.T, s *Set, name, args string) (string, bool) {
	t.Helper()
	r := result(t, s, name, args)
	return r.Text, r.Failed
}

func result(t *testing.T, s *Set, name, args string) Result {
	t.Helper()
	return s.Run(t.Context(), llm.ToolCall{ID: "c", Name: name, Arguments: json.RawMessage(args)})
}

func TestWriteReadEdit(t *testing.T) {
	s, dir := newSet(t)
	if out, failed := run(
		t,
		s,
		"write_file",
		`{"path":"a/b.txt","content":"one\ntwo\nthree\n"}`,
	); failed {
		t.Fatal(out)
	}
	out, failed := run(t, s, "read_file", `{"path":"a/b.txt","start_line":2,"line_count":1}`)
	if failed || out != "2: two\n[more lines available; next start_line=3]\n" {
		t.Fatalf("read = %q", out)
	}
	if out, failed := run(
		t,
		s,
		"edit_file",
		`{"path":"a/b.txt","old_string":"two","new_string":"2"}`,
	); failed {
		t.Fatal(out)
	}
	data, err := os.ReadFile(filepath.Join(dir, "a/b.txt"))
	if err != nil || string(data) != "one\n2\nthree\n" {
		t.Fatalf("file = %q, %v", data, err)
	}
	if out, failed := run(
		t,
		s,
		"edit_file",
		`{"path":"a/b.txt","old_string":"e","new_string":"E"}`,
	); !failed ||
		!strings.Contains(out, "occurs 3 times") {
		t.Fatalf("ambiguous edit = %q", out)
	}
}

func TestStrictArguments(t *testing.T) {
	s, _ := newSet(t)
	if out, failed := run(
		t,
		s,
		"read_file",
		`{"file":"x"}`,
	); !failed ||
		!strings.Contains(out, "invalid arguments") {
		t.Fatalf("unknown field = %q", out)
	}
	if out, failed := run(t, s, "nope", `{}`); !failed {
		t.Fatalf("unknown tool = %q", out)
	}
}

func TestGlobAndGrep(t *testing.T) {
	s, dir := newSet(t)
	for path, content := range map[string]string{
		"main.go":            "package main\nfunc main() {}\n",
		"pkg/x/util.go":      "package x\n// TODO: tidy\n",
		"pkg/x/util_test.go": "package x\n",
		".git/HEAD":          "TODO\n",
		"README.md":          "TODO later\n",
	} {
		path = filepath.Join(dir, path)
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	out, _ := run(t, s, "glob_files", `{"pattern":"**/*_test.go"}`)
	if out != "pkg/x/util_test.go" {
		t.Fatalf("glob = %q", out)
	}
	out, _ = run(t, s, "glob_files", `{"pattern":"*.go"}`)
	if strings.Count(out, "\n") != 2 {
		t.Fatalf("base-name glob = %q", out)
	}
	out, _ = run(t, s, "grep_files", `{"query":"TODO","include":"*.go"}`)
	if out != "pkg/x/util.go:2: // TODO: tidy" {
		t.Fatalf("grep = %q", out)
	}
	out, _ = run(t, s, "grep_files", `{"query":"TODO","limit":1}`)
	if !strings.Contains(out, "limit reached") {
		t.Fatalf("limited grep = %q", out)
	}
}

func TestShellRunsInTheSessionDir(t *testing.T) {
	s, dir := newSet(t)
	out, failed := run(t, s, "shell", `{"action":"run","command":"pwd"}`)
	if failed {
		t.Fatal(out)
	}
	var observation shell.Observation
	if err := json.Unmarshal([]byte(out), &observation); err != nil {
		t.Fatal(err)
	}
	resolved, _ := filepath.EvalSymlinks(dir)
	if got := strings.TrimSpace(observation.Output); got != dir && got != resolved {
		t.Fatalf("pwd = %q, want %q", got, dir)
	}
}

func TestEffectsDescribeChanges(t *testing.T) {
	dir := t.TempDir()
	s := New(dir, shell.New(nil), &fakeSubagents{})
	for _, c := range []struct{ name, args, want string }{
		{"shell", `{"action":"run","command":"make"}`, "run make in " + dir},
		{"shell", `{"action":"poll","id":"sh1"}`, ""},
		{"edit_file", `{"path":"a.go"}`, "edit " + filepath.Join(dir, "a.go")},
		{"read_file", `{}`, ""},
		{SubagentTool, `{"task":"t"}`, ""},
		{MachinesTool, `{}`, ""},
	} {
		call := llm.ToolCall{Name: c.name, Arguments: json.RawMessage(c.args)}
		if got := s.Effect(call); got != c.want {
			t.Errorf("%s %s: effect = %q, want %q", c.name, c.args, got, c.want)
		}
	}
}

func TestCapKeepsHeadAndTail(t *testing.T) {
	text := strings.Repeat("a", maxOutput) + strings.Repeat("b", 10)
	got := Cap(text)
	if len(got) > maxOutput+64 || !strings.HasPrefix(got, "aaa") || !strings.HasSuffix(got, "bbb") {
		t.Fatalf("cap kept %d bytes", len(got))
	}
}

// without a limit, grep stops at the default even within one file, and
// long lines are cut at a rune boundary.
func TestGrepDefaultLimitAndLongLines(t *testing.T) {
	s, dir := newSet(t)
	many := strings.Repeat("hit\n", defaultMatches+50)
	long := "hit" + strings.Repeat("é", maxLineText) + "\n"
	if err := os.WriteFile(filepath.Join(dir, "a.txt"), []byte(long+many), 0o600); err != nil {
		t.Fatal(err)
	}
	out, _ := run(t, s, "grep_files", `{"query":"hit"}`)
	lines := strings.Split(out, "\n")
	if len(lines) != defaultMatches+1 ||
		!strings.HasSuffix(out, "[limit reached; narrow the search]") {
		t.Fatalf("%d lines, ends %q", len(lines), lines[len(lines)-1])
	}
	if !utf8.ValidString(lines[0]) || !strings.HasSuffix(lines[0], "...") {
		t.Fatalf("long line = %q", lines[0])
	}
}

func TestResultPreservesMetadataAndCapsErrors(t *testing.T) {
	long := strings.Repeat("x", maxOutput+100)
	facts := &event.Facts{Plan: &event.Plan{Title: "test"}}
	attachments := []llm.Attachment{{Ref: "image-ref", Mime: "image/png"}}
	for _, tc := range []struct {
		name   string
		err    error
		failed bool
		want   string
	}{
		{name: "success", want: Cap(long)},
		{name: "failed result", failed: true, want: Cap(long)},
		{name: "error", err: errors.New(long), want: Cap("error: " + long)},
		{name: "failure", err: failure(long), want: Cap(long)},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s := &Set{
				tools: []Tool{
					{
						Spec: llm.ToolSpec{Name: "image"},
						Run: func(context.Context, json.RawMessage) (Result, error) {
							return Result{
								Text:        long,
								Failed:      tc.failed,
								Facts:       facts,
								Attachments: attachments,
							}, tc.err
						},
					},
				},
			}
			got := s.Run(t.Context(), llm.ToolCall{Name: "image"})
			if got.Text != tc.want || got.Failed != (tc.failed || tc.err != nil) ||
				got.Facts != facts ||
				!slices.Equal(got.Attachments, attachments) {
				t.Fatalf(
					"result metadata or capped text changed: failed=%v facts=%p attachments=%+v text bytes=%d",
					got.Failed,
					got.Facts,
					got.Attachments,
					len(got.Text),
				)
			}
		})
	}
}
