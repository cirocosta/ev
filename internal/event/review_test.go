package event

import (
	"encoding/json"
	"strings"
	"testing"
)

func TestReviewTextQuotesEachAnchor(t *testing.T) {
	r := &Review{
		Summary: "Close, but two things.",
		Comments: []Comment{
			{
				Kind: CommentDiff, Location: "limiter.ts:26-28",
				Quote:   "+    if (count <= 0) {\n+      return false;\n+    }\n",
				Comment: "Throw instead of returning `false`.",
			},
			{
				Kind: CommentText, Location: "Your answer in turn 1",
				Quote: "Clamped elapsed time.\nNo tests.", Comment: "Run the tests.",
			},
			{Kind: CommentTool, Quote: "go test ./...", Comment: "Use -race."},
			{
				Kind: CommentDiff, Location: "a.go:3", Quote: "-x := \"```\"",
				Suggestion: "x := 1\n",
			},
		},
	}
	want := "Review: 4 comments on this session. Address each one.\n" +
		"\nClose, but two things.\n" +
		"\n## 1. limiter.ts:26-28\n\n" +
		"```diff\n+    if (count <= 0) {\n+      return false;\n+    }\n```\n\n" +
		"Throw instead of returning `false`.\n" +
		"\n## 2. Your answer in turn 1\n\n> Clamped elapsed time.\n> No tests.\n\nRun the tests.\n" +
		"\n## 3. A tool call\n\n```\ngo test ./...\n```\n\nUse -race.\n" +
		"\n## 4. a.go:3\n\n````diff\n-x := \"```\"\n````\n\n" +
		"\nReplace exactly these lines with:\n\n```\nx := 1\n```\n"
	if got := r.Text(); got != want {
		t.Fatalf("text:\n%s\nwant:\n%s", got, want)
	}
}

func TestReviewCheck(t *testing.T) {
	ok := Comment{Kind: CommentPrompt, Comment: "shorter"}
	many := make([]Comment, maxComments+1)
	for i := range many {
		many[i] = ok
	}
	for _, c := range []struct {
		review Review
		err    string
	}{
		{Review{Comments: []Comment{ok}}, ""},
		{Review{}, "1 to 50 comments"},
		{Review{Comments: many}, "1 to 50 comments"},
		{Review{Comments: []Comment{{Kind: "file", Comment: "x"}}}, `unknown kind "file"`},
		{Review{Comments: []Comment{{Kind: CommentDiff, Comment: " "}}}, "comment or a suggestion"},
		{Review{Comments: []Comment{{Kind: CommentDiff, Suggestion: "y"}}}, ""},
		{
			Review{Comments: []Comment{{
				Kind: CommentText, Comment: "x",
				Quote: strings.Repeat("q", maxCommentBytes+1),
			}}},
			"at most 8192 bytes",
		},
	} {
		err := c.review.Check()
		if c.err == "" && err != nil ||
			c.err != "" && (err == nil || !strings.Contains(err.Error(), c.err)) {
			t.Errorf("%+v: %v, want %q", c.review, err, c.err)
		}
	}
}

func TestInputKeepsItsReview(t *testing.T) {
	plain, err := json.Marshal(Input{ID: "a", Text: "t", Mode: Queue})
	if err != nil || strings.Contains(string(plain), "review") {
		t.Fatalf("plain input: %s, %v", plain, err)
	}
	in := Input{ID: "a", Mode: Queue, Review: &Review{Comments: []Comment{
		{Kind: CommentTest, Anchor: "test:c1:0:1", Comment: "flaky"},
	}}}
	data, _ := json.Marshal(in)
	var back Input
	if err := json.Unmarshal(data, &back); err != nil || back.Review == nil ||
		back.Review.Comments[0].Anchor != "test:c1:0:1" {
		t.Fatalf("%s: %+v, %v", data, back, err)
	}
}
