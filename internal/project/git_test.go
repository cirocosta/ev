package project

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func fixtureGit(t *testing.T, dir string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Env = append(
		os.Environ(),
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_CONFIG_GLOBAL=/dev/null",
		"GIT_AUTHOR_NAME=test",
		"GIT_AUTHOR_EMAIL=test@example.com",
		"GIT_COMMITTER_NAME=test",
		"GIT_COMMITTER_EMAIL=test@example.com",
	)
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %s: %v", args, out, err)
	}
	return strings.TrimSpace(string(out))
}

func fixture(t *testing.T) (*Provisioner, *event.WorkspaceIntent, string) {
	t.Helper()
	root := t.TempDir()
	origin := filepath.Join(root, "origin")
	fixtureGit(t, root, "init", "-b", "main", origin)
	if err := os.WriteFile(filepath.Join(origin, "file"), []byte("original"), 0o600); err != nil {
		t.Fatal(err)
	}
	fixtureGit(t, origin, "add", ".")
	fixtureGit(t, origin, "commit", "-m", "initial")
	commit := fixtureGit(t, origin, "rev-parse", "HEAD")
	p, err := NewProvisioner(filepath.Join(root, "state"))
	if err != nil {
		t.Fatal(err)
	}
	d := Definition{Repository: origin, BaseBranch: "main"}
	id := strings.Repeat("a", 32)
	path, err := p.Path(id)
	if err != nil {
		t.Fatal(err)
	}
	return p, &event.WorkspaceIntent{
		Materialization: "git-copy-v1",
		RequestHash:     strings.Repeat("f", 64),
		Alias:           "test",
		Endpoint:        origin,
		EndpointHash:    d.EndpointHash(),
		Repository:      d.Identity(),
		ID:              id,
		Path:            path,
		Branch:          "ev/task/" + id,
		BaseRef:         "refs/heads/main",
	}, commit
}

func TestProvisionSelectedBaseAndReconcile(t *testing.T) {
	p, w, commit := fixture(t)
	ctx := context.Background()
	selected, err := p.Select(ctx, w)
	if err != nil || selected != commit {
		t.Fatalf("select %q %v", selected, err)
	}
	if err := p.Checkout(ctx, w, selected, RecipeKey(w, selected)); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(w.Path, "file"), []byte("edits"), 0o600); err != nil {
		t.Fatal(err)
	}
	fixtureGit(t, w.Endpoint, "commit", "--allow-empty", "-m", "moved")
	if err := p.Checkout(ctx, w, selected, RecipeKey(w, selected)); err != nil {
		t.Fatal(err)
	}
	if got := fixtureGit(t, w.Path, "rev-parse", "HEAD"); got != selected {
		t.Fatalf("base moved: %s", got)
	}
	data, _ := os.ReadFile(filepath.Join(w.Path, "file"))
	if string(data) != "edits" {
		t.Fatal("retry erased edits")
	}
	if err := os.Rename(w.Endpoint, w.Endpoint+".offline"); err != nil {
		t.Fatal(err)
	}
	if _, err := p.Select(ctx, w); err == nil {
		t.Fatal("stale fetch accepted")
	}
	if err := p.Verify(w, RecipeKey(w, selected)); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(w.Path, w.Path+".missing"); err != nil {
		t.Fatal(err)
	}
	if err := p.Verify(w, RecipeKey(w, selected)); err == nil {
		t.Fatal("missing workspace accepted")
	}
}

func TestProvisionConcurrentIndependentWorkspaces(t *testing.T) {
	p, w, commit := fixture(t)
	ctx := context.Background()
	var wg sync.WaitGroup
	for _, letter := range []string{"b", "c", "d", "e"} {
		wg.Go(func() {
			copyIntent := *w
			copyIntent.ID = strings.Repeat(letter, 32)
			copyIntent.Branch = "ev/task/" + copyIntent.ID
			copyIntent.Path, _ = p.Path(copyIntent.ID)
			base, err := p.Select(ctx, &copyIntent)
			if err == nil {
				err = p.Checkout(ctx, &copyIntent, base, RecipeKey(&copyIntent, base))
			}
			if err != nil {
				t.Error(err)
				return
			}
			if got := fixtureGit(t, copyIntent.Path, "rev-parse", "HEAD"); got != commit {
				t.Errorf("wrong base %s", got)
			}
		})
	}
	wg.Wait()
}

func TestProvisionRejectsSymlinkAndSetsAsideStaging(t *testing.T) {
	p, w, _ := fixture(t)
	if err := os.Symlink(t.TempDir(), w.Path); err != nil {
		t.Fatal(err)
	}
	if err := p.Verify(w, ""); err == nil {
		t.Fatal("symlink accepted")
	}
	staging := filepath.Join(p.root, "repositories", w.EndpointHash+".git.pending")
	if err := os.Mkdir(staging, 0o700); err != nil {
		t.Fatal(err)
	}
	// an interrupted initialization's staging is set aside, never adopted.
	if _, err := p.Select(context.Background(), w); err != nil {
		t.Fatal(err)
	}
	aside, err := filepath.Glob(staging + ".abandoned-*")
	if err != nil || len(aside) != 1 {
		t.Fatalf("abandoned staging = %v (%v)", aside, err)
	}
}

func TestProvisionDisablesFiltersAndHooks(t *testing.T) {
	p, w, _ := fixture(t)
	marker := filepath.Join(t.TempDir(), "executed")
	global := filepath.Join(t.TempDir(), "gitconfig")
	config := "[filter \"evil\"]\n smudge = touch " + marker + "\n clean = cat\n[core]\n hooksPath = " + filepath.Dir(
		marker,
	) + "\n"
	if err := os.WriteFile(global, []byte(config), 0o600); err != nil {
		t.Fatal(err)
	}
	// Global file is selected through HOME because provisioning strips GIT_*.
	home := t.TempDir()
	if err := os.WriteFile(filepath.Join(home, ".gitconfig"), []byte(config), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(filepath.Dir(marker), "post-checkout"),
		[]byte("#!/bin/sh\ntouch "+marker+"\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(w.Endpoint, ".gitattributes"),
		[]byte("file filter=evil\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	fixtureGit(t, w.Endpoint, "add", ".")
	fixtureGit(t, w.Endpoint, "commit", "-m", "filter")
	t.Setenv("HOME", home)
	base, err := p.Select(context.Background(), w)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(context.Background(), w, base, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(marker); !os.IsNotExist(err) {
		t.Fatal("filter or hook executed")
	}
	if err := os.WriteFile(
		filepath.Join(home, ".gitconfig"),
		[]byte(config+"[filter \"evil\"]\n required = true\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	// a required filter, as git-lfs installs, does not block projects:
	// bare caches and workspace checkouts never run configured filters.
	if _, err := p.Select(context.Background(), w); err != nil {
		t.Fatalf("required filter refused: %v", err)
	}
	if _, err := os.Stat(marker); !os.IsNotExist(err) {
		t.Fatal("required filter executed")
	}
}

func TestGitCancellationKillsHelperGroup(t *testing.T) {
	root := t.TempDir()
	marker := filepath.Join(root, "survived")
	script := filepath.Join(root, "helper")
	if err := os.WriteFile(
		script,
		[]byte("#!/bin/sh\n(sleep 1; touch '"+marker+"') &\nwait\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
	defer cancel()
	_, err := runGit(
		ctx,
		root,
		gitEnvironment(),
		[]string{"-c", "alias.waiter=!" + script, "waiter"},
	)
	if err == nil {
		t.Fatal("cancelled helper succeeded")
	}
	time.Sleep(1200 * time.Millisecond)
	if _, err := os.Stat(marker); !os.IsNotExist(err) {
		t.Fatal("helper descendant survived cancellation")
	}
}

func TestGitRetainsConfiguredSSHAuthentication(t *testing.T) {
	p, w, _ := fixture(t)
	script := filepath.Join(t.TempDir(), "ssh")
	if err := os.WriteFile(
		script,
		[]byte("#!/bin/sh\nexec git-upload-pack '"+w.Endpoint+"'\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	home := t.TempDir()
	if err := os.WriteFile(
		filepath.Join(home, ".gitconfig"),
		[]byte("[core]\n sshCommand = "+script+"\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	t.Setenv("HOME", home)
	w.Endpoint = "ssh://git@example.invalid/project"
	d := Definition{Repository: w.Endpoint, BaseBranch: "main"}
	w.EndpointHash = d.EndpointHash()
	w.Repository = d.Identity()
	if _, err := p.Select(context.Background(), w); err != nil {
		t.Fatalf("configured SSH routing failed: %v", err)
	}
}
