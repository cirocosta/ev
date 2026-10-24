package event

import (
	"math/rand/v2"
	"strings"
	"testing"
)

func TestTitleMatchesNormalizedRunePrefix(t *testing.T) {
	check := func(text string) {
		t.Helper()
		runes := []rune(strings.Join(strings.Fields(text), " "))
		want := string(runes[:min(len(runes), titleRunes)])
		if got := Title(text); got != want {
			t.Fatalf("Title(%q) = %q, want %q", text, got, want)
		}
	}
	for _, text := range []string{
		"", " \t\n\u2003\u0085", "  fix\n the  parser ",
		strings.Repeat("x", 79) + "   next", strings.Repeat("界", 81),
		"\xff \xfe\u00a0e\u0301\u200b", strings.Repeat("x", 100000),
	} {
		check(text)
	}
	alphabet := []string{
		"a",
		"界",
		"e\u0301",
		" ",
		"\t",
		"\n",
		"\r",
		"\v",
		"\u2003",
		"\u0085",
		"\u00a0",
		"\u200b",
		"\xff",
	}
	random := rand.New(rand.NewPCG(1, 2))
	for range 1000 {
		var text strings.Builder
		for range random.IntN(250) {
			text.WriteString(alphabet[random.IntN(len(alphabet))])
		}
		check(text.String())
	}
}
