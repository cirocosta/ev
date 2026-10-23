package server

import (
	"os"
	"path/filepath"
	"testing"
)

func TestSSHScanLiteralBounded(t *testing.T) {
	d := t.TempDir()
	p := filepath.Join(d, "config")
	if err := os.WriteFile(
		p,
		[]byte(
			"Host alpha *.example !bad beta\nMatch exec touch /tmp/never\nHost alpha conditional\nInclude "+p+"\nProxyCommand touch /tmp/never\n",
		),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	got := scanSSHAliases([]string{p}, d)
	if len(got.Aliases) != 3 {
		t.Fatalf("%+v", got)
	}
}

func TestSSHOnboardingValidation(t *testing.T) {
	for _, host := range []string{"-oProxyCommand=x", "a;touch x", "a\nb", ""} {
		if err := validateSSHRequest(
			sshRequest{ID: "test", Host: host, Action: "check"},
		); err == nil {
			t.Fatalf("accepted %q", host)
		}
	}
}

func TestSSHScanEqualsAndQuotedInclude(t *testing.T) {
	d := t.TempDir()
	included := filepath.Join(d, "hosts space")
	if err := os.WriteFile(included, []byte("Host=inside\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	p := filepath.Join(d, "config")
	if err := os.WriteFile(
		p,
		[]byte("Host=one\nHost = two\nInclude \""+included+"\"\nInclude $UNSUPPORTED\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	got := scanSSHAliases([]string{p}, d)
	if len(got.Aliases) != 3 || len(got.Warnings) < 2 {
		t.Fatalf("%+v", got)
	}
}
