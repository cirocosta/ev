//go:build darwin || linux

package nativefile

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
	"time"
)

func gitTestRun(t *testing.T, dir string, args ...string) {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Env = append(
		os.Environ(),
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_AUTHOR_NAME=test",
		"GIT_AUTHOR_EMAIL=test@example.com",
		"GIT_COMMITTER_NAME=test",
		"GIT_COMMITTER_EMAIL=test@example.com",
	)
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("git %v: %s: %v", args, out, err)
	}
}

// assertGitListing checks that inline and deferred status agree.
func assertGitListing(t *testing.T, root, path string, want map[string]string) {
	t.Helper()
	assertGitProbe(t, inlineGit, root, path, want)
	assertGitProbe(t, deferredGit, root, path, want)
}

func assertGitProbe(
	t *testing.T,
	probe func(*testing.T, string, string) map[string]string,
	root, path string,
	want map[string]string,
) {
	t.Helper()
	got := probe(t, root, path)
	if len(got) != len(want) {
		t.Fatalf("statuses %q, want %q", got, want)
	}
	for name, status := range want {
		if got[name] != status {
			t.Errorf("%q: got %q want %q", name, got[name], status)
		}
	}
}

func inlineGit(t *testing.T, root, path string) map[string]string {
	t.Helper()
	listing, err := List(root, path, false)
	if err != nil {
		t.Fatal(err)
	}
	if listing.GitDeferred {
		t.Fatal("inline listing marked deferred")
	}
	data, _ := json.Marshal(listing.Entries)
	var entries []struct {
		Name      string
		GitStatus string `json:"git_status"`
	}
	if err := json.Unmarshal(data, &entries); err != nil {
		t.Fatal(err)
	}
	got := map[string]string{}
	for _, e := range entries {
		if e.GitStatus != "" {
			got[e.Name] = e.GitStatus
		}
	}
	return got
}

// deferredGit applies a separate status to a deferred listing by name,
// as clients do.
func deferredGit(t *testing.T, root, path string) map[string]string {
	t.Helper()
	listing, err := List(root, path, true)
	if err != nil {
		t.Fatal(err)
	}
	if !listing.GitDeferred {
		t.Fatal("deferred listing not marked")
	}
	status, err := Status(root, path)
	if err != nil {
		t.Fatal(err)
	}
	if status.Path != path || status.Entries == nil {
		t.Fatalf("status: %+v", status)
	}
	got := map[string]string{}
	for _, entry := range listing.Entries {
		if entry.GitStatus != "" {
			t.Fatalf("deferred listing carries %q", entry.GitStatus)
		}
		if code := status.Entries[entry.Name]; code != "" {
			got[entry.Name] = code
		}
	}
	return got
}

func TestGitScriptChanges(t *testing.T) {
	root := t.TempDir()
	gitTestRun(t, root, "init", "-q")
	script := "mkdir -p 'nested space/deleted' 'nested space/mixed'; printf old > 'nested space/file\nname'; printf old > 'nested space/deleted/file'; printf old > 'nested space/mixed/file'; printf ignored > .gitignore"
	cmd := exec.Command("sh", "-c", script)
	cmd.Dir = root
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("setup: %s %v", out, err)
	}
	gitTestRun(t, root, "add", ".")
	gitTestRun(t, root, "commit", "-qm", "initial")
	cmd = exec.Command(
		"sh",
		"-c",
		"printf new >> 'nested space/file\nname'; rm 'nested space/deleted/file'; printf added > 'nested space/staged'; printf new > 'nested space/mixed/new'; printf change >> 'nested space/mixed/file'; printf new > 'nested space/untracked'; printf ignored > ignored",
	)
	cmd.Dir = root
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("change: %s %v", out, err)
	}
	gitTestRun(t, root, "add", "nested space/staged")
	assertGitListing(t, root, "", map[string]string{"nested space": "M"})
	want := map[string]string{
		"file\nname": "M",
		"deleted":    "D",
		"mixed":      "M",
		"staged":     "A",
		"untracked":  "?",
	}
	assertGitListing(t, root, "nested space", want)
	assertGitListing(t, filepath.Join(root, "nested space"), "", want)
	worktree := filepath.Join(t.TempDir(), "linked")
	gitTestRun(t, root, "worktree", "add", "-qb", "linked", worktree)
	if err := os.WriteFile(filepath.Join(worktree, "new"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	assertGitListing(t, worktree, "", map[string]string{"new": "?"})
	assertGitListing(t, t.TempDir(), "", map[string]string{})
}

func TestGitConflictAndInvalidRecords(t *testing.T) {
	for _, xy := range []string{"DD", "AU", "UD", "UA", "DU", "AA", "UU"} {
		statuses, ok := parseGitStatus(
			[]byte(" M parent/other\x00"+xy+" parent/conflict\x00?? parent/new\x00"),
			"",
		)
		if !ok || statuses["parent"] != "U" {
			t.Fatalf("%s: %v %v", xy, statuses, ok)
		}
	}
	for _, data := range []string{" M good\x00 M broken", "?? ../bad\x00", "bad\x00"} {
		if _, ok := parseGitStatus([]byte(data), ""); ok {
			t.Fatalf("accepted %q", data)
		}
	}
}

func TestGitProbeFailuresOmitAllDecorations(t *testing.T) {
	for name, script := range map[string]string{
		"failure":   "printf ' M file\\000'; exit 1",
		"malformed": "printf ' M file\\000broken'",
		"limit":     "printf ' M file\\000'; /usr/bin/head -c 1048576 /dev/zero",
		"timeout":   "exec /bin/sleep 10",
	} {
		t.Run(name, func(t *testing.T) {
			bin := t.TempDir()
			if err := os.WriteFile(
				filepath.Join(bin, "git"),
				[]byte(
					"#!/bin/sh\nif [ \"$5\" = rev-parse ]; then printf '\\n'; exit 0; fi\n"+script+"\n",
				),
				0o700,
			); err != nil {
				t.Fatal(err)
			}
			t.Setenv("PATH", bin)
			root := t.TempDir()
			if err := os.WriteFile(filepath.Join(root, "file"), nil, 0o600); err != nil {
				t.Fatal(err)
			}
			assertGitListing(t, root, "", map[string]string{})
		})
	}
	t.Run("unavailable", func(t *testing.T) {
		t.Setenv("PATH", t.TempDir())
		assertGitListing(t, t.TempDir(), "", map[string]string{})
	})
}

func TestGitUnsafeComponents(t *testing.T) {
	for _, path := range []string{"good/../bad", "good/./bad", "good//bad", "/bad", "good/../../bad"} {
		if _, ok := parseGitStatus([]byte(" M "+path+"\x00"), ""); ok {
			t.Errorf("accepted unsafe path %q", path)
		}
	}
}

func TestGitEnvironmentIsolation(t *testing.T) {
	root := t.TempDir()
	gitTestRun(t, root, "init", "-q")
	if err := os.WriteFile(filepath.Join(root, "file"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	for _, key := range []string{"GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_CONFIG_COUNT"} {
		t.Run(key, func(t *testing.T) {
			t.Setenv(key, filepath.Join(t.TempDir(), "absent"))
			assertGitListing(t, root, "", map[string]string{"file": "?"})
		})
	}
}

func TestGitDisablesFSMonitor(t *testing.T) {
	root := t.TempDir()
	gitTestRun(t, root, "init", "-q")
	marker := filepath.Join(t.TempDir(), "marker")
	hook := filepath.Join(t.TempDir(), "hook")
	if err := os.WriteFile(hook, []byte("#!/bin/sh\n: > '"+marker+"'\n"), 0o700); err != nil {
		t.Fatal(err)
	}
	gitTestRun(t, root, "config", "core.fsmonitor", hook)
	if err := os.WriteFile(filepath.Join(root, "file"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	assertGitListing(t, root, "", map[string]string{"file": "?"})
	if _, err := os.Stat(marker); !os.IsNotExist(err) {
		t.Fatalf("fsmonitor executed: %v", err)
	}
}

func TestGitDirectorySubstitutionOmitsDecorations(t *testing.T) {
	probes := map[string]func(*testing.T, string, string) map[string]string{
		"inline":   inlineGit,
		"deferred": deferredGit,
	}
	for _, command := range []string{"rev-parse", "status"} {
		for mode, probe := range probes {
			t.Run(command+"/"+mode, func(t *testing.T) {
				root := filepath.Join(t.TempDir(), "repo")
				if err := os.Mkdir(root, 0o700); err != nil {
					t.Fatal(err)
				}
				other := t.TempDir()
				if err := os.WriteFile(filepath.Join(root, "file"), nil, 0o600); err != nil {
					t.Fatal(err)
				}
				bin := t.TempDir()
				script := "#!/bin/sh\nif [ \"$5\" = '" + command + "' ]; then /bin/mv '" + root + "' '" + root + "-original'; /bin/ln -s '" + other + "' '" + root + "'; fi\nif [ \"$5\" = rev-parse ]; then printf '\\n'; else printf '?? file\\000'; fi\n"
				if err := os.WriteFile(
					filepath.Join(bin, "git"),
					[]byte(script),
					0o700,
				); err != nil {
					t.Fatal(err)
				}
				t.Setenv("PATH", bin)
				assertGitProbe(t, probe, root, "", map[string]string{})
			})
		}
	}
}

func TestGitStatusCombinationsAndOrder(t *testing.T) {
	for xy, want := range map[string]string{"AM": "M", "AD": "M", "AT": "M", "MM": "M", "MD": "M", "MT": "M", "TM": "M", "TD": "M", "TT": "M", "A ": "A", " D": "D"} {
		got, ok := parseGitStatus([]byte(xy+" file\x00"), "")
		if !ok || got["file"] != want {
			t.Errorf("%s: %v %v", xy, got, ok)
		}
	}
	for _, data := range []string{"A  dir/a\x00?? dir/b\x00UU dir/c\x00", "UU dir/c\x00?? dir/b\x00A  dir/a\x00"} {
		got, ok := parseGitStatus([]byte(data), "")
		if !ok || got["dir"] != "U" {
			t.Fatalf("order: %v %v", got, ok)
		}
	}
}

func TestGitOutputExactBound(t *testing.T) {
	var out gitOutput
	if n, err := out.Write(
		bytes.Repeat([]byte{'x'}, gitOutputLimit),
	); err != nil ||
		n != gitOutputLimit {
		t.Fatalf("exact bound: %d %v", n, err)
	}
	if n, err := out.Write([]byte{'x'}); err == nil || n != 0 {
		t.Fatalf("overflow: %d %v", n, err)
	}
	if out.data.Len() != gitOutputLimit {
		t.Fatal("overflow changed output")
	}
}

func TestGitDiscardsStderr(t *testing.T) {
	bin := t.TempDir()
	if err := os.WriteFile(
		filepath.Join(bin, "git"),
		[]byte("#!/bin/sh\n/usr/bin/head -c 2097152 /dev/zero >&2\nprintf ok\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin)
	dir, err := openDirectory(t.TempDir(), "")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = dir.Close() }()
	data, err := runGit(context.Background(), dir, dir.Name(), "status")
	if err != nil || string(data) != "ok" {
		t.Fatalf("stderr affected result: %q %v", data, err)
	}
}

func TestGitSkipsSlowFolders(t *testing.T) {
	previous := gitTimeout
	// long enough that rev-parse, which answers at once, never times out
	// on a loaded machine; status sleeps far past it.
	gitTimeout = time.Second
	t.Cleanup(func() { gitTimeout = previous })
	bin := t.TempDir()
	calls := filepath.Join(t.TempDir(), "calls")
	script := "#!/bin/sh\nprintf x >> '" + calls + "'\nif [ \"$5\" = rev-parse ]; then printf '\\n'; exit 0; fi\nexec /bin/sleep 10\n"
	if err := os.WriteFile(filepath.Join(bin, "git"), []byte(script), 0o700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin)
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, "file"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	assertGitListing(t, root, "", map[string]string{})
	assertGitListing(t, root, "", map[string]string{})
	data, err := os.ReadFile(calls)
	if err != nil || string(data) != "xx" {
		t.Fatalf("git ran %q times after a timeout: %v", data, err)
	}
}
