package project

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func TestVolumeIndependentHistory(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	fixtureGit(t, w.Endpoint, "commit", "--allow-empty", "-m", "ancestor2")
	fixtureGit(t, w.Endpoint, "commit", "--allow-empty", "-m", "ancestor3")
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	// exercise complete packed ancestry, not just the fixture's loose objects.
	fixtureGit(t, p.cache(w), "repack", "-ad")
	start := time.Now()
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	t.Logf("cold workspace: %s", time.Since(start))
	// the clone copes with packed refs and a commit graph in the cache.
	fixtureGit(t, p.cache(w), "pack-refs", "--all")
	fixtureGit(t, p.cache(w), "commit-graph", "write", "--reachable")
	sibling := *w
	sibling.ID = strings.Repeat("b", 32)
	sibling.Branch = "ev/task/" + sibling.ID
	sibling.Path, _ = p.Path(sibling.ID)
	// fresh IDs fetch even when the cache already holds the base.
	if _, err := p.Select(ctx, &sibling); err != nil {
		t.Fatal(err)
	}
	start = time.Now()
	if err := p.Checkout(ctx, &sibling, base, RecipeKey(&sibling, base)); err != nil {
		t.Fatal(err)
	}
	t.Logf("warm workspace: %s", time.Since(start))
	assertIndependentFiles(t, w.Path, sibling.Path)
	assertIndependentFiles(t, filepath.Join(p.cache(w), "objects"),
		filepath.Join(w.Path, ".git", "objects"), filepath.Join(sibling.Path, ".git", "objects"))
	if err := os.WriteFile(
		filepath.Join(w.Path, "file"),
		[]byte("private edits"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	fixtureGit(t, w.Path, "add", "file")
	fixtureGit(t, w.Path, "commit", "-m", "private commit")
	fixtureGit(t, w.Path, "checkout", "-b", "private-branch")
	fixtureGit(t, w.Path, "config", "user.name", "private identity")
	if got := fixtureGit(t, sibling.Path, "rev-parse", "HEAD"); got != base {
		t.Fatal("sibling ref changed")
	}
	data, err := os.ReadFile(filepath.Join(sibling.Path, "file"))
	if err != nil || string(data) != "original" {
		t.Fatal("sibling bytes changed")
	}
	for _, path := range []string{filepath.Join(p.root, "repositories"), w.Endpoint} {
		if err := os.RemoveAll(path); err != nil {
			t.Fatal(err)
		}
	}
	// Ready verification and offline Git do not need any cache containers.
	for _, intent := range []*event.WorkspaceIntent{w, &sibling} {
		if err := p.Verify(intent, RecipeKey(intent, base)); err != nil {
			t.Fatal(err)
		}
		if got := fixtureGit(t, intent.Path, "rev-list", "--count", base); got != "3" {
			t.Fatalf("history incomplete: %s", got)
		}
		fixtureGit(t, intent.Path, "diff", base+"^", base)
		fixtureGit(t, intent.Path, "branch", "offline", base+"~2")
		fixtureGit(t, intent.Path, "commit", "--allow-empty", "-m", "offline")
	}
}

func assertIndependentFiles(t *testing.T, paths ...string) {
	t.Helper()
	seen := map[string][]os.FileInfo{}
	for _, root := range paths {
		err := filepath.Walk(root, func(path string, info os.FileInfo, err error) error {
			if err != nil {
				return err
			}
			if !info.Mode().IsRegular() {
				return nil
			}
			rel, _ := filepath.Rel(root, path)
			for _, prior := range seen[rel] {
				if os.SameFile(info, prior) {
					t.Errorf("hardlink/shared inode: %s", path)
				}
			}
			seen[rel] = append(seen[rel], info)
			return nil
		})
		if err != nil {
			t.Fatal(err)
		}
	}
}

func TestVolumePublicationCheckpoints(t *testing.T) {
	for _, phase := range []string{"built", "published"} {
		t.Run(phase, func(t *testing.T) {
			p, w, _ := fixture(t)
			ctx := context.Background()
			base, err := p.Select(ctx, w)
			if err != nil {
				t.Fatal(err)
			}
			injected := errors.New("injected checkpoint failure")
			hit := false
			p.checkpoint = func(got string) error {
				if got == phase {
					hit = true
					return injected
				}
				return nil
			}
			if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); !errors.Is(err, injected) {
				t.Fatalf("checkpoint: %v", err)
			}
			if !hit {
				t.Fatal("checkpoint missed")
			}
			p.checkpoint = nil
			if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err != nil {
				t.Fatal(err)
			}
			if err := p.Verify(w, RecipeKey(w, base)); err != nil {
				t.Fatal(err)
			}
			if phase == "built" {
				assertSetAside(t, p)
			}
		})
	}
}

// assertSetAside checks that an interrupted stage was moved aside, not
// deleted, before the retry rebuilt it.
func assertSetAside(t *testing.T, p *Provisioner) {
	t.Helper()
	aside, err := filepath.Glob(filepath.Join(p.root, "staging", "*.abandoned-*"))
	if err != nil || len(aside) != 1 {
		t.Fatalf("abandoned stages = %v (%v)", aside, err)
	}
}

func TestPublishedRetryPreservesDirtyIndexAndBranch(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	p.checkpoint = func(phase string) error {
		if phase == "published" {
			return errors.New("lost publication response")
		}
		return nil
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err == nil {
		t.Fatal("injection missed")
	}
	p.checkpoint = nil
	fixtureGit(t, w.Path, "checkout", "-b", "manual")
	if err := os.WriteFile(filepath.Join(w.Path, "file"), []byte("staged"), 0o600); err != nil {
		t.Fatal(err)
	}
	fixtureGit(t, w.Path, "add", "file")
	index, err := os.ReadFile(filepath.Join(w.Path, ".git", "index"))
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	after, err := os.ReadFile(filepath.Join(w.Path, ".git", "index"))
	if err != nil || string(after) != string(index) {
		t.Fatal("retry changed staged index")
	}
	if got := fixtureGit(t, w.Path, "branch", "--show-current"); got != "manual" {
		t.Fatal("retry changed branch")
	}
}

func TestPublicationDoesNotReplaceEmptyDestination(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	p.checkpoint = func(phase string) error {
		if phase == "built" {
			return os.Mkdir(w.Path, 0o700)
		}
		return nil
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err == nil {
		t.Fatal("replaced unexpected empty destination")
	}
	p.checkpoint = nil
	// a retry does not adopt it either.
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err == nil {
		t.Fatal("adopted unexpected empty destination")
	}
	entries, err := os.ReadDir(w.Path)
	if err != nil || len(entries) != 0 {
		t.Fatal("unexpected destination was touched")
	}
}

func TestCheckoutRefusesSymlinkedDestination(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(t.TempDir(), w.Path); err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err == nil {
		t.Fatal("adopted a symlinked destination")
	}
}

func TestCheckoutSetsAsideOlderStage(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	// a completed stage of the earlier layout is rebuilt, not adopted.
	stage := filepath.Join(p.root, "staging", "workspace-"+w.ID, ".git")
	if err := os.MkdirAll(stage, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(stage, "ev-owner.json"), []byte("{}"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	if err := p.Verify(w, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	assertSetAside(t, p)
}

func TestUnsupportedHistoricalLayoutUntouched(t *testing.T) {
	p, w, _ := fixture(t)
	w.Materialization = ""
	if err := os.Mkdir(w.Path, 0o700); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(w.Path, "precious")
	if err := os.WriteFile(path, []byte("retain"), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := p.Select(context.Background(), w); err == nil {
		t.Fatal("historical select accepted")
	}
	if err := p.Checkout(
		context.Background(),
		w,
		strings.Repeat("a", 40),
		strings.Repeat("b", 64),
	); err == nil {
		t.Fatal("historical checkout accepted")
	}
	if err := p.Verify(w, ""); err == nil {
		t.Fatal("historical execution accepted")
	}
	data, err := os.ReadFile(path)
	if err != nil || string(data) != "retain" {
		t.Fatal("historical data touched")
	}
}

// TestCheckoutLikeAClone checks out what a clone without external
// filters would: built-in conversions apply, LFS files stay pointers and
// submodules stay empty directories.
func TestCheckoutLikeAClone(t *testing.T) {
	p, w, _ := fixture(t)
	attrs := "file text eol=crlf\n*.bin filter=lfs diff=lfs merge=lfs -text\n"
	if err := os.WriteFile(
		filepath.Join(w.Endpoint, ".gitattributes"),
		[]byte(attrs),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(w.Endpoint, "file"), []byte("a\nb\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	pointer := "version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 1\n"
	if err := os.WriteFile(
		filepath.Join(w.Endpoint, "large.bin"),
		[]byte(pointer),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	fixtureGit(t, w.Endpoint, "add", ".gitattributes", "file", "large.bin")
	commit := fixtureGit(t, w.Endpoint, "rev-parse", "HEAD")
	fixtureGit(t, w.Endpoint, "update-index", "--add", "--cacheinfo", "160000,"+commit+",module")
	fixtureGit(t, w.Endpoint, "commit", "-m", "attributes and a submodule")
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	for name, want := range map[string]string{"file": "a\r\nb\r\n", "large.bin": pointer} {
		data, err := os.ReadFile(filepath.Join(w.Path, name))
		if err != nil || string(data) != want {
			t.Fatalf("%s = %q (%v), want %q", name, data, err, want)
		}
	}
	if entries, err := os.ReadDir(
		filepath.Join(w.Path, "module"),
	); err != nil ||
		len(entries) != 0 {
		t.Fatalf("submodule directory: %v %v", entries, err)
	}
	if status := fixtureGit(t, w.Path, "status", "--porcelain"); status != "" {
		t.Fatalf("status = %q", status)
	}
}

func canonicalTemp(t *testing.T) string {
	t.Helper()
	path, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	return path
}

func TestVolumeProcessInterruption(t *testing.T) {
	if path := os.Getenv("EV_VOLUME_KILL_PACKET"); path != "" {
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		var packet struct {
			Root   string
			Intent event.WorkspaceIntent
			Commit string
			Phase  string
		}
		if err := json.Unmarshal(data, &packet); err != nil {
			t.Fatal(err)
		}
		p, err := NewProvisioner(packet.Root)
		if err != nil {
			t.Fatal(err)
		}
		p.checkpoint = func(phase string) error {
			if phase == packet.Phase {
				fmt.Println("volume checkpoint")
				time.Sleep(time.Minute)
			}
			return nil
		}
		if err := p.Checkout(
			context.Background(),
			&packet.Intent,
			packet.Commit,
			RecipeKey(&packet.Intent, packet.Commit),
		); err != nil {
			t.Fatal(err)
		}
		t.Fatal("process checkpoint missed")
	}
	for _, phase := range []string{"built", "published"} {
		t.Run(phase, func(t *testing.T) {
			p, w, _ := fixture(t)
			ctx := context.Background()
			base, err := p.Select(ctx, w)
			if err != nil {
				t.Fatal(err)
			}
			packet := struct {
				Root   string
				Intent event.WorkspaceIntent
				Commit string
				Phase  string
			}{p.root, *w, base, phase}
			data, err := json.Marshal(packet)
			if err != nil {
				t.Fatal(err)
			}
			path := filepath.Join(t.TempDir(), "packet.json")
			if err := os.WriteFile(path, data, 0o600); err != nil {
				t.Fatal(err)
			}
			childCtx, cancel := context.WithTimeout(ctx, 20*time.Second)
			defer cancel()
			child := exec.CommandContext(
				childCtx,
				os.Args[0],
				"-test.run=^TestVolumeProcessInterruption$",
			)
			child.Env = append(os.Environ(), "EV_VOLUME_KILL_PACKET="+path)
			pipe, err := child.StdoutPipe()
			if err != nil {
				t.Fatal(err)
			}
			child.Stderr = os.Stderr
			if err := child.Start(); err != nil {
				t.Fatal(err)
			}
			scanner := bufio.NewScanner(pipe)
			found := false
			for scanner.Scan() {
				if scanner.Text() == "volume checkpoint" {
					found = true
					break
				}
			}
			_ = child.Process.Kill()
			_ = child.Wait()
			if !found {
				t.Fatal("child did not reach checkpoint")
			}
			if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err != nil {
				t.Fatal(err)
			}
			if err := p.Verify(w, RecipeKey(w, base)); err != nil {
				t.Fatal(err)
			}
			if phase == "built" {
				assertSetAside(t, p)
			}
		})
	}
}

func TestWorkspaceMarkerMustMatchSelectedRecipe(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	path := ownerPath(w.Path)
	o, err := readOwner(path)
	if err != nil {
		t.Fatal(err)
	}
	o.Commit = strings.Repeat("b", 40)
	o.Recipe = RecipeKey(w, o.Commit)
	data, err := json.Marshal(o)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := p.Verify(w, RecipeKey(w, base)); err == nil {
		t.Fatal("marker replaced selected event authority")
	}
}

func TestMaterializationIgnoresHostDefaults(t *testing.T) {
	p, w, _ := fixture(t)
	home := canonicalTemp(t)
	attrs := filepath.Join(home, "attributes")
	if err := os.WriteFile(attrs, []byte("* text eol=crlf\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	config := "[init]\n defaultObjectFormat = sha256\n[core]\n autocrlf = true\n attributesFile = " + attrs + "\n"
	if err := os.WriteFile(filepath.Join(home, ".gitconfig"), []byte(config), 0o600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", home)
	t.Setenv("GIT_DEFAULT_HASH", "sha256")
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	format, err := fixedGit(ctx, w.Path, "rev-parse", "--show-object-format")
	if err != nil || strings.TrimSpace(format) != "sha1" {
		t.Fatalf("host changed object format: %q %v", format, err)
	}
	if got := fixtureGit(t, w.Path, "rev-parse", "HEAD"); got != base {
		t.Fatalf("HEAD = %s, want %s", got, base)
	}
}

func TestAcquisitionRefSymlinkRejectedBeforeFetch(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	if _, err := p.Select(ctx, w); err != nil {
		t.Fatal(err)
	}
	repo := filepath.Join(p.root, "repositories", w.EndpointHash+".git")
	outside := filepath.Join(canonicalTemp(t), "refs")
	if err := os.Rename(filepath.Join(repo, "refs"), outside); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(repo, "refs")); err != nil {
		t.Fatal(err)
	}
	target := filepath.Join(outside, "remotes", "origin", "main")
	before, err := os.ReadFile(target)
	if err != nil {
		t.Fatal(err)
	}
	fixtureGit(t, w.Endpoint, "commit", "--allow-empty", "-m", "new-remote-head")
	if _, err := p.Select(ctx, w); err == nil {
		t.Fatal("accepted administration symlink")
	}
	after, err := os.ReadFile(target)
	if err != nil || string(before) != string(after) {
		t.Fatal("fetch wrote outside managed administration before validation")
	}
}

func TestWorkspaceIsConfiguredAsAClone(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	if got := strings.TrimSpace(fixtureGit(t, w.Path, "rev-parse", "origin/main")); got != base {
		t.Fatalf("origin/main = %q, want %q", got, base)
	}
	for key, want := range map[string]string{
		"core.logallrefupdates": "true",
		"remote.origin.fetch":   "+refs/heads/*:refs/remotes/origin/*",
	} {
		if got := strings.TrimSpace(
			fixtureGit(t, w.Path, "config", "--local", "--get", key),
		); got != want {
			t.Fatalf("%s = %q, want %q", key, got, want)
		}
	}
	refs := fixtureGit(t, w.Path, "for-each-ref", "--format=%(refname)")
	if refs != "refs/heads/"+w.Branch+"\nrefs/remotes/origin/main" {
		t.Fatalf("refs = %q", refs)
	}
	if out, err := exec.Command("git", "-C", w.Path, "config", "--local", "--get", "core.hooksPath").
		Output(); err == nil {
		t.Fatalf("hooks disabled: %q", out)
	}
	if err := p.Verify(w, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	// an agent's ordinary work keeps the workspace valid.
	if err := os.WriteFile(filepath.Join(w.Path, "file"), []byte("changed"), 0o600); err != nil {
		t.Fatal(err)
	}
	fixtureGit(t, w.Path, "commit", "-qam", "work")
	fixtureGit(t, w.Path, "fetch", "-q", "origin")
	if err := p.Verify(w, RecipeKey(w, base)); err != nil {
		t.Fatalf("verify after a commit and a fetch: %v", err)
	}
	// nor do the agent's own replacements or a shallow fetch.
	if err := os.Mkdir(filepath.Join(w.Path, ".git", "refs", "replace"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := p.Verify(w, RecipeKey(w, base)); err != nil {
		t.Fatalf("verify with replacements: %v", err)
	}
}

// TestVerifyAcceptsOlderOwnerRecords keeps workspaces of the earlier
// seed-based layout resumable: their records carry stage, destination
// and digest fields.
func TestVerifyAcceptsOlderOwnerRecords(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	recipe := RecipeKey(w, base)
	if err := p.Checkout(ctx, w, base, recipe); err != nil {
		t.Fatal(err)
	}
	older, err := json.Marshal(map[string]string{
		"kind":        "workspace",
		"id":          w.ID,
		"request":     w.RequestHash,
		"endpoint":    w.Endpoint,
		"commit":      base,
		"recipe":      recipe,
		"stage":       filepath.Join(p.root, "staging", "workspace-"+w.ID),
		"destination": w.Path,
		"digest":      strings.Repeat("d", 64),
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(ownerPath(w.Path), older, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := p.Verify(w, recipe); err != nil {
		t.Fatal(err)
	}
}

func TestCheckoutRefusesGitAliasPaths(t *testing.T) {
	for _, alias := range []string{".git", ".GIT", ".git.", "git~1"} {
		t.Run(alias, func(t *testing.T) {
			p, w, _ := fixture(t)
			blob := fixtureGitInput(t, w.Endpoint, "[core]\n", "hash-object", "-w", "--stdin")
			inner := fixtureGitInput(t, w.Endpoint, "100644 blob "+blob+"\tconfig\n", "mktree")
			outer := fixtureGitInput(t, w.Endpoint, "040000 tree "+inner+"\t"+alias+"\n", "mktree")
			commit := fixtureGit(t, w.Endpoint, "commit-tree", "-m", "alias", outer)
			fixtureGit(t, w.Endpoint, "update-ref", "refs/heads/main", commit)
			ctx := context.Background()
			base, err := p.Select(ctx, w)
			if err != nil {
				t.Fatal(err)
			}
			if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); err == nil {
				t.Fatal("checked out a .git alias")
			}
			if _, err := os.Lstat(w.Path); !os.IsNotExist(err) {
				t.Fatal("published a workspace with a .git alias")
			}
		})
	}
}

func fixtureGitInput(t *testing.T, dir, input string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL=/dev/null")
	cmd.Stdin = strings.NewReader(input)
	out, err := cmd.Output()
	if err != nil {
		t.Fatalf("git %v: %v", args, err)
	}
	return strings.TrimSpace(string(out))
}

func TestCheckoutRefusesCaseCollisions(t *testing.T) {
	for _, paths := range [][]string{{"README", "readme"}, {"A", "a/file"}} {
		seen := map[string]string{}
		if collides(paths[0], seen) || !collides(paths[1], seen) {
			t.Fatalf("collision %v missed", paths)
		}
	}
	p, w, _ := fixture(t)
	if folds, err := caseInsensitive(p.root); err != nil || !folds {
		t.Skip("case-sensitive filesystem")
	}
	blob := fixtureGitInput(t, w.Endpoint, "x\n", "hash-object", "-w", "--stdin")
	tree := fixtureGitInput(
		t, w.Endpoint, "100644 blob "+blob+"\tREADME\n100644 blob "+blob+"\treadme\n", "mktree",
	)
	commit := fixtureGit(t, w.Endpoint, "commit-tree", "-m", "collision", tree)
	fixtureGit(t, w.Endpoint, "update-ref", "refs/heads/main", commit)
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, base, RecipeKey(w, base)); !errors.Is(err, errCollision) {
		t.Fatalf("checkout = %v, want a collision", err)
	}
}

// the integrity check runs during the checkout: its error wins over the
// checkout's, and a stage that fails it is never published.
func TestCheckoutRefusesIncompleteHistory(t *testing.T) {
	for _, missing := range []string{"ancestor", "checked-out blob"} {
		t.Run(missing, func(t *testing.T) {
			p, w, _ := fixture(t)
			ctx := context.Background()
			fixtureGit(t, w.Endpoint, "commit", "--allow-empty", "-m", "second")
			commit, err := p.Select(ctx, w)
			if err != nil {
				t.Fatal(err)
			}
			object := fixtureGit(t, p.cache(w), "rev-parse", commit+"^")
			if missing == "checked-out blob" {
				object = fixtureGit(t, p.cache(w), "rev-parse", commit+":file")
			}
			if err := os.Remove(
				filepath.Join(p.cache(w), "objects", object[:2], object[2:]),
			); err != nil {
				t.Fatal(err)
			}
			err = p.Checkout(ctx, w, commit, RecipeKey(w, commit))
			if err == nil || err.Error() != "selected Git history is invalid or incomplete" {
				t.Fatalf("incomplete history: %v", err)
			}
			if _, err := os.Lstat(w.Path); !os.IsNotExist(err) {
				t.Fatal("incomplete workspace was published")
			}
		})
	}
}
