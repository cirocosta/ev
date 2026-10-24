package term

import (
	"bytes"
	"strings"
	"testing"
)

func TestFailedPreviewKeepsThreeLinesAndCount(t *testing.T) {
	for _, c := range []struct {
		text string
		want string
	}{
		{"", "  \n"},
		{" \n\t ", "  \n"},
		{"one\n", "  one\n"},
		{"one\ntwo\nthree", "  one\n  two\n  three\n"},
		{" one\n\nthree\nfour\nfive \n", "  one\n  \n  three\n  + 2 more lines\n"},
		{strings.Repeat("a", 220) + "\ntwo\nthree\nfour", "  " + strings.Repeat("a", 200) + "...\n  two\n  three\n  + 1 more lines\n"},
	} {
		var out bytes.Buffer
		v := NewView(&out, ViewOptions{})
		if err := v.preview(c.text); err != nil {
			t.Fatal(err)
		}
		if got := out.String(); got != c.want {
			t.Fatalf("preview(%q) = %q, want %q", c.text, got, c.want)
		}
	}
}
