package cli

import (
	"strings"
	"testing"
)

func TestLiveDumpServerRequirement(t *testing.T) {
	for _, args := range [][]string{
		{"--live", "abc"},
		{"abc", "--live", "--full"},
		{"--full", "--live", "abc"},
		{"--live", "--", "abc"},
	} {
		if !liveDump(args) {
			t.Errorf("valid live dump needs discovery: %v", args)
		}
	}
	for _, input := range []string{
		"--help", "--live", "--live --unknown", "--live --full --full abc",
		"--live --live abc", "--live abc extra", "--full file", "--full -- --live",
	} {
		if liveDump(strings.Fields(input)) {
			t.Errorf("offline or malformed dump must not start server: %s", input)
		}
	}
}
