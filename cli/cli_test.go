package cli

import (
	"bytes"
	"context"
	"flag"
	"io"
	"slices"
	"strings"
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

func TestHelpProjects(t *testing.T) {
	for _, command := range []string{"--help", "help"} {
		t.Run(command, func(t *testing.T) {
			var out, stderr bytes.Buffer
			code := Run(context.Background(), []string{command}, IO{
				Out: &out, Err: &stderr, Getenv: func(string) string { return "" },
			}, "test")
			if code != 0 {
				t.Fatalf("exit %d: %s", code, &stderr)
			}
			help := strings.Join(strings.Fields(out.String()+stderr.String()), " ")
			for _, want := range []string{
				"ev projects [--remote NAME]",
				"ev projects show ALIAS [--remote NAME]",
				"ev sessions [--remote NAME] [--project ALIAS]",
				"--project ALIAS",
				"--base BRANCH",
				"--project-retry ID",
				"requires --project",
				"mutually exclusive with --cwd",
				"filter sessions by repository key",
				"Project creation and retry require an interactive terminal",
				"not supported by ev ask, ev resume, or piped/redirected prompts",
				"original target and saved request; no creation overrides",
			} {
				if !strings.Contains(help, want) {
					t.Errorf("help missing %q", want)
				}
			}
			if strings.Contains(help, "ev projects list") {
				t.Error("help advertises unsupported projects list command")
			}
		})
	}
}

// #330: the flags engineers try first print the version too.
func TestVersionFlags(t *testing.T) {
	for _, arg := range []string{"version", "--version", "-version", "-v"} {
		var out, stderr bytes.Buffer
		code := Run(context.Background(), []string{arg}, IO{
			Out: &out, Err: &stderr, Getenv: func(string) string { return "" },
		}, "v1.2.3")
		if code != 0 || out.String() != "ev v1.2.3\n" {
			t.Errorf("%s: exit %d, out %q, err %q", arg, code, &out, &stderr)
		}
	}
}
