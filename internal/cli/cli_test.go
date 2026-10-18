package cli

import (
	"flag"
	"io"
	"slices"
	"testing"
)

func TestParseInterleaved(t *testing.T) {
	for _, test := range []struct {
		args       []string
		url        string
		positional []string
	}{
		{[]string{"add", "xps", "--url", "http://x"}, "http://x", []string{"add", "xps"}},
		{[]string{"--url", "http://x", "add"}, "http://x", []string{"add"}},
		{[]string{"say", "--", "--url", "y"}, "", []string{"say", "--url", "y"}},
	} {
		flags := flag.NewFlagSet("t", flag.ContinueOnError)
		flags.SetOutput(io.Discard)
		url := flags.String("url", "", "")
		got, err := parseInterleaved(flags, test.args)
		if err != nil || *url != test.url || !slices.Equal(got, test.positional) {
			t.Fatalf("%v: url %q args %q, %v", test.args, *url, got, err)
		}
	}
}
