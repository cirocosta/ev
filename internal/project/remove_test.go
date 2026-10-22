package project

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
)

func TestRemoveSafety(t *testing.T) {
	for _, kind := range []string{"clean", "tracked", "hidden", "untracked", "ignored", "commit", "other-ref", "reflog", "baseline-no-remotes", "tamper", "shared"} {
		t.Run(kind, func(t *testing.T) {
			p, w, commit := fixture(t)
			ctx := context.Background()
			recipe := RecipeKey(w, commit)
			if _, err := p.Select(ctx, w); err != nil {
				t.Fatal(err)
			}
			if err := p.Checkout(ctx, w, commit, recipe); err != nil {
				t.Fatal(err)
			}
			write := func(name, content string) {
				t.Helper()
				if err := os.MkdirAll(
					filepath.Dir(filepath.Join(w.Path, name)),
					0o700,
				); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(
					filepath.Join(w.Path, name),
					[]byte(content),
					0o600,
				); err != nil {
					t.Fatal(err)
				}
			}
			switch kind {
			case "hidden":
				fixtureGit(t, w.Path, "update-index", "--assume-unchanged", "file")
				write("file", "hidden edit")
			case "tracked":
				write("file", "changed")
			case "untracked":
				write("new", "data")
			case "ignored":
				write(".git/info/exclude", "secret\n")
				write("secret", "data")
			case "commit", "other-ref", "reflog":
				fixtureGit(t, w.Path, "commit", "--allow-empty", "-m", "local")
				if kind == "other-ref" {
					fixtureGit(t, w.Path, "tag", "saved")
				}
				if kind != "commit" {
					fixtureGit(t, w.Path, "reset", "--hard", commit)
				}
			case "baseline-no-remotes":
				fixtureGit(t, w.Path, "update-ref", "-d", "refs/remotes/origin/main")
			case "tamper":
				write(".git/ev-owner.json", "{}")
			case "shared":
				write(".git/commondir", "/tmp/other")
			}
			err := p.Remove(ctx, w, recipe, false)
			switch kind {
			case "clean", "baseline-no-remotes":
				if err != nil {
					t.Fatal(err)
				}
			case "tamper", "shared":
				if err == nil {
					t.Fatal("ownership accepted")
				}
				if err := p.Remove(ctx, w, recipe, true); err == nil {
					t.Fatal("force bypassed ownership")
				}
				return
			default:
				if !errors.Is(err, ErrWorkspaceDirty) {
					t.Fatalf("want dirty, got %v", err)
				}
				if err := p.Remove(ctx, w, recipe, true); err != nil {
					t.Fatal(err)
				}
			}
			if _, err := os.Lstat(w.Path); !os.IsNotExist(err) {
				t.Fatalf("workspace remains: %v", err)
			}
			if err := p.Remove(ctx, w, recipe, false); err != nil {
				t.Fatal(err)
			}
			if err := p.Checkout(ctx, w, commit, recipe); err == nil {
				t.Fatal("deleted workspace recreated")
			}
			if _, err := os.Stat(p.cache(w)); err != nil {
				t.Fatal("cache removed", err)
			}
		})
	}
}

func TestRemoveRejectsRedirectedWorktree(t *testing.T) {
	for _, name := range []string{"file", "untracked"} {
		t.Run(name, func(t *testing.T) {
			p, w, commit := fixture(t)
			ctx := t.Context()
			recipe := RecipeKey(w, commit)
			if _, err := p.Select(ctx, w); err != nil {
				t.Fatal(err)
			}
			if err := p.Checkout(ctx, w, commit, recipe); err != nil {
				t.Fatal(err)
			}
			path := filepath.Join(w.Path, name)
			const content = "irreplaceable edits"
			if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
				t.Fatal(err)
			}
			// the source has the baseline files, but none of the workspace edits.
			fixtureGit(t, w.Path, "config", "core.worktree", w.Endpoint)
			if err := p.PreflightRemove(ctx, w, recipe, false); !errors.Is(err, ErrWorkspaceDirty) {
				t.Errorf("preflight = %v, want dirty workspace", err)
			}
			if err := p.Remove(ctx, w, recipe, false); !errors.Is(err, ErrWorkspaceDirty) {
				t.Fatalf("remove = %v, want dirty workspace", err)
			}
			data, err := os.ReadFile(path)
			if err != nil || string(data) != content {
				t.Fatalf("workspace data = %q, %v; want %q", data, err, content)
			}
		})
	}
}

func TestRemoveMissingBinding(t *testing.T) {
	p, w, commit := fixture(t)
	ctx := context.Background()
	if err := p.Remove(ctx, w, RecipeKey(w, commit), false); err != nil {
		t.Fatal(err)
	}
	w.Path = filepath.Join(t.TempDir(), "missing")
	if err := p.Remove(ctx, w, RecipeKey(w, commit), true); err == nil {
		t.Fatal("invalid missing binding accepted")
	}
}

func TestRemovePartialRetry(t *testing.T) {
	p, w, commit := fixture(t)
	ctx := context.Background()
	recipe := RecipeKey(w, commit)
	if _, err := p.Select(ctx, w); err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, commit, recipe); err != nil {
		t.Fatal(err)
	}
	interrupted := errors.New("interrupted")
	p.checkpoint = func(phase string) error {
		if phase == "removing" {
			return interrupted
		}
		return nil
	}
	if err := p.Remove(ctx, w, recipe, false); !errors.Is(err, interrupted) {
		t.Fatal(err)
	}
	// Simulate RemoveAll deleting administration before failing. The receipt
	// remains outside the payload and proves ownership on retry after restart.
	if err := os.RemoveAll(filepath.Join(p.removalPath(w), ".git")); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewProvisioner(p.root)
	if err != nil {
		t.Fatal(err)
	}
	started, err := restarted.RemovalStarted(ctx, w, recipe)
	if err != nil || !started {
		t.Fatalf("partial removal receipt: %v, %v", started, err)
	}
	bad := *w
	bad.RequestHash = "different"
	if _, err := restarted.RemovalStarted(ctx, &bad, recipe); err == nil {
		t.Fatal("receipt inspection accepted wrong ownership")
	}
	if err := restarted.Remove(ctx, &bad, recipe, true); err == nil {
		t.Fatal("receipt tamper accepted")
	}
	if err := restarted.Remove(ctx, w, recipe, false); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Lstat(p.removalPath(w)); !os.IsNotExist(err) {
		t.Fatal("payload remains", err)
	}
}

func TestPreflightRemoveHasNoDeletionEffects(t *testing.T) {
	p, w, commit := fixture(t)
	ctx := context.Background()
	recipe := RecipeKey(w, commit)
	if _, err := p.Select(ctx, w); err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(ctx, w, commit, recipe); err != nil {
		t.Fatal(err)
	}
	if err := p.PreflightRemove(ctx, w, recipe, false); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(p.removalPath(w) + ".json"); !os.IsNotExist(err) {
		t.Fatalf("preflight published receipt: %v", err)
	}
	if err := p.Verify(w, recipe); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(w.Path, "late-edit"), []byte("keep"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := p.Remove(ctx, w, recipe, false); !errors.Is(err, ErrWorkspaceDirty) {
		t.Fatalf("remove did not recheck risk: %v", err)
	}
	if err := p.PreflightRemove(ctx, w, recipe, true); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(p.removalPath(w) + ".json"); !os.IsNotExist(err) {
		t.Fatalf("forced preflight published receipt: %v", err)
	}
}
