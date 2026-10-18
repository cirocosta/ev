package mark

import (
	"encoding/json"
	"reflect"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// words returns what each mark's spans cover, to check offsets.
func words(source string, marks []event.Mark) [][2]string {
	var out [][2]string
	for _, m := range marks {
		out = append(out, [2]string{source[m.Src[0]:m.Src[1]], source[m.Text[0]:m.Text[1]]})
	}
	return out
}

func TestParseFindsLinksAndTheirSpans(t *testing.T) {
	source := "The suite [failed](ev:ref/sh1) and **[the *fix* `x`](ev:ref/sh2 \"title (with) parens\")** " +
		"holds. See [parse.go:12](parse.go#L12) and [ü](ev:unsure \"a -- b\").\n"
	marks := parse(source)
	want := [][2]string{
		{"[failed](ev:ref/sh1)", "failed"},
		{"[the *fix* `x`](ev:ref/sh2 \"title (with) parens\")", "the *fix* `x`"},
		{"[parse.go:12](parse.go#L12)", "parse.go:12"},
		{"[ü](ev:unsure \"a -- b\")", "ü"},
	}
	if got := words(source, marks); !reflect.DeepEqual(got, want) {
		t.Fatalf("spans:\n got %q\nwant %q", got, want)
	}
	if marks[2].Path != "parse.go" || marks[2].Line != 12 {
		t.Errorf("file mark: %+v", marks[2])
	}
	if marks[3].Kind != "unsure" || marks[3].Invalid == "" {
		t.Errorf("an unsupported kind must be invalid: %+v", marks[3])
	}
}

func TestParseSkipsCodeAndOtherLinks(t *testing.T) {
	source := "`[a](ev:ref/sh1)` and\n\n```\n[b](ev:ref/sh1)\n```\n\n" +
		"    [c](ev:ref/sh1)\n\n[web](https://x.dev/a.go) [up](../x.go) [abs](/etc/passwd) [frag](#top)\n"
	if marks := parse(source); len(marks) != 0 {
		t.Fatalf("want no marks, got %+v", marks)
	}
}

func TestParseReadsFileLines(t *testing.T) {
	marks := parse("[a](internal/x.go#L10-L20) [b](./y.go#L3-4) [c](z.go)")
	got := [][3]any{}
	for _, m := range marks {
		got = append(got, [3]any{m.Path, m.Line, m.EndLine})
	}
	want := [][3]any{{"internal/x.go", 10, 20}, {"y.go", 3, 4}, {"z.go", 0, 0}}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("got %v, want %v", got, want)
	}
}

func TestParseMarksBadRefsAndHeadingsInvalid(t *testing.T) {
	marks := parse("# [x](ev:ref/sh1)\n\n[y](ev:ref/call_1) [z](ev:ref)\n")
	for _, m := range marks {
		if m.Invalid == "" {
			t.Errorf("want invalid: %+v", m)
		}
	}
	if len(marks) != 3 {
		t.Fatalf("want 3 marks, got %d", len(marks))
	}
}

func shell(callID, action, id string) []event.Message {
	args, _ := json.Marshal(map[string]string{"action": action, "id": id})
	return []event.Message{
		{
			Message: llm.Message{
				Role:      llm.Assistant,
				ToolCalls: []llm.ToolCall{{ID: callID, Name: "shell", Arguments: args}},
			},
		},
		{
			Message: llm.Message{Role: llm.Tool, ToolCallID: callID},
			Facts:   &event.Facts{Shell: &event.ShellFacts{ID: id}},
		},
	}
}

func TestFindResolvesTheLatestRunAndItsPolls(t *testing.T) {
	var log []event.Message
	log = append(log, shell("c1", "run", "sh1")...)
	log = append(log, shell("c2", "poll", "sh1")...)
	// a restarted server starts at sh1 again.
	log = append(log, shell("c3", "run", "sh1")...)
	log = append(log, shell("c4", "poll", "sh1")...)
	log = append(log, shell("c5", "run", "sh2")...)
	marks := Find("[a](ev:ref/sh1) [b](ev:ref/sh9)", log)
	if got := marks[0].Calls; !reflect.DeepEqual(got, []string{"c3", "c4"}) {
		t.Errorf("sh1 resolved to %v", got)
	}
	if marks[1].Invalid != "unknown ref" || marks[1].Calls != nil {
		t.Errorf("sh9: %+v", marks[1])
	}
}

func TestFindKeepsAPollWithoutItsRun(t *testing.T) {
	marks := Find("[a](ev:ref/sh4)", shell("c9", "poll", "sh4"))
	if got := marks[0].Calls; !reflect.DeepEqual(got, []string{"c9"}) {
		t.Errorf("got %v", got)
	}
}

func TestFindLimitsRefs(t *testing.T) {
	log := shell("c1", "run", "sh1")
	answer := ""
	for range MaxRefs + 2 {
		answer += "[x](ev:ref/sh1) "
	}
	marks := Find(answer, log)
	for i, m := range marks {
		over := m.Invalid == "over budget"
		if over != (i >= MaxRefs) {
			t.Errorf("mark %d: %+v", i, m)
		}
	}
}
