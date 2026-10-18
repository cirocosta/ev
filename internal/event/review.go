package event

import (
	"errors"
	"fmt"
	"strings"
)

// Review is a reader's comments on parts of a session, sent as one input:
// a summary and the comments, each at the part it is about.
type Review struct {
	Summary  string    `json:"summary,omitzero"`
	Comments []Comment `json:"comments"`
}

// Comment is one comment of a review. Kind says what it is about, Anchor
// is where a client shows it, Location and Quote say it for the model,
// and Suggestion is the text that should replace the quoted lines of a
// diff, when the reader wrote one.
type Comment struct {
	Kind       string `json:"kind"`
	Anchor     string `json:"anchor,omitzero"`
	Location   string `json:"location,omitzero"`
	Quote      string `json:"quote,omitzero"`
	Comment    string `json:"comment"`
	Suggestion string `json:"suggestion,omitzero"`
}

// Comment kinds: what a comment is about.
const (
	// CommentDiff is about lines of a file change.
	CommentDiff = "diff"
	// CommentText is about part of an answer.
	CommentText = "text"
	// CommentPrompt is about the reader's own prompt.
	CommentPrompt = "prompt"
	// CommentTool is about a tool call and its output.
	CommentTool = "tool"
	// CommentTest is about a test of a run.
	CommentTest = "test"
	// CommentPlan is about a step of the plan.
	CommentPlan = "plan"
	// CommentQuestion is about a question the model asked.
	CommentQuestion = "question"
)

// Review limits, so that one input stays a reasonable part of the log
// and of the model's context.
const (
	maxComments      = 50
	maxCommentBytes  = 8 << 10
	maxLocationBytes = 512
)

// Check accepts a review of 1 to 50 comments of known kinds, each with a
// comment or a suggestion, within the size limits.
func (r *Review) Check() error {
	if len(r.Comments) == 0 || len(r.Comments) > maxComments {
		return fmt.Errorf("a review needs 1 to %d comments", maxComments)
	}
	if len(r.Summary) > maxCommentBytes {
		return fmt.Errorf("a review summary holds at most %d bytes", maxCommentBytes)
	}
	for i, c := range r.Comments {
		if err := c.check(); err != nil {
			return fmt.Errorf("comment %d: %w", i+1, err)
		}
	}
	return nil
}

func (c Comment) check() error {
	switch c.Kind {
	case CommentDiff, CommentText, CommentPrompt, CommentTool, CommentTest,
		CommentPlan, CommentQuestion:
	default:
		return fmt.Errorf("unknown kind %q", c.Kind)
	}
	if strings.TrimSpace(c.Comment) == "" && c.Suggestion == "" {
		return errors.New("write a comment or a suggestion")
	}
	if len(c.Anchor) > maxLocationBytes || len(c.Location) > maxLocationBytes {
		return fmt.Errorf("an anchor or location holds at most %d bytes", maxLocationBytes)
	}
	for _, text := range []string{c.Quote, c.Comment, c.Suggestion} {
		if len(text) > maxCommentBytes {
			return fmt.Errorf("a quote, comment, or suggestion holds at most %d bytes",
				maxCommentBytes)
		}
	}
	return nil
}

// Text is the review as the model reads it: the summary, then each comment
// under where it is, with the quoted lines or words it is about.
func (r *Review) Text() string {
	var b strings.Builder
	fmt.Fprintf(&b, "Review: %d %s on this session. Address each one.\n",
		len(r.Comments), plural(len(r.Comments), "comment", "comments"))
	if summary := strings.TrimSpace(r.Summary); summary != "" {
		b.WriteString("\n" + summary + "\n")
	}
	for i, c := range r.Comments {
		fmt.Fprintf(&b, "\n## %d. %s\n\n", i+1, c.heading())
		if quote := strings.TrimRight(c.Quote, "\n"); quote != "" {
			b.WriteString(c.quoted(quote) + "\n\n")
		}
		if comment := strings.TrimSpace(c.Comment); comment != "" {
			b.WriteString(comment + "\n")
		}
		if c.Suggestion != "" {
			b.WriteString("\nReplace exactly these lines with:\n\n" +
				fenced("", strings.TrimRight(c.Suggestion, "\n")) + "\n")
		}
	}
	return b.String()
}

// heading names where a comment is: its location, else its kind.
func (c Comment) heading() string {
	if c.Location != "" {
		return c.Location
	}
	return map[string]string{
		CommentDiff: "A file change", CommentText: "Your answer",
		CommentPrompt: "My prompt", CommentTool: "A tool call", CommentTest: "A test",
		CommentPlan: "A plan step", CommentQuestion: "Your question",
	}[c.Kind]
}

// quoted is a comment's quote: code in a fence, words as a quote.
func (c Comment) quoted(quote string) string {
	switch c.Kind {
	case CommentDiff:
		return fenced("diff", quote)
	case CommentTool, CommentTest:
		return fenced("", quote)
	default:
		return "> " + strings.ReplaceAll(quote, "\n", "\n> ")
	}
}

// fenced puts text in a code fence longer than any run of backticks in
// it.
func fenced(language, text string) string {
	longest, run := 0, 0
	for _, r := range text {
		if r == '`' {
			run++
			longest = max(longest, run)
		} else {
			run = 0
		}
	}
	fence := strings.Repeat("`", max(3, longest+1))
	return fence + language + "\n" + text + "\n" + fence
}

func plural(n int, one, many string) string {
	if n == 1 {
		return one
	}
	return many
}
