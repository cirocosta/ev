package project

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

// ErrWorkspaceDirty means local data may be lost. Explicit force acknowledges it.
var ErrWorkspaceDirty = errors.New(
	"the workspace has uncommitted files or unpushed commits; confirm discard to remove it",
)

var errWorkspaceAbsent = errors.New("workspace is absent")

func (p *Provisioner) removalPath(w *event.WorkspaceIntent) string {
	return filepath.Join(p.root, "staging", "remove-"+w.ID)
}

// Remove deletes only a verified managed workspace, never its repository cache.
// A durable ownership receipt outside the tree survives partial removal. It is
// retained to prevent Checkout from recreating a workspace after deletion.
// Callers must prevent concurrent agent writes; the lock serializes provisioning,
// not arbitrary Git commands or filesystem edits by the workspace's user.
func (p *Provisioner) Remove(
	ctx context.Context,
	w *event.WorkspaceIntent,
	recipe string,
	force bool,
) error {
	unlock, err := p.lockRemoval(ctx, w)
	if err != nil {
		return err
	}
	defer unlock()
	dest := p.removalPath(w)
	o, err := readOwner(dest + ".json")
	if err == nil {
		if err := matchRemovalOwner(o, w, recipe); err != nil {
			return err
		}
		return p.finishRemoval(ctx, w, dest, force)
	}
	if !os.IsNotExist(err) {
		return err
	}
	if err := p.prepareRemoval(ctx, w, recipe, force, dest); errors.Is(err, errWorkspaceAbsent) {
		return nil
	} else if err != nil {
		return err
	}
	return p.finishRemoval(ctx, w, dest, force)
}

// PreflightRemove checks cleanup authority and risk without publishing a receipt
// or moving files. Remove repeats these checks because user edits can race it.
func (p *Provisioner) PreflightRemove(
	ctx context.Context,
	w *event.WorkspaceIntent,
	recipe string,
	force bool,
) error {
	unlock, err := p.lockRemoval(ctx, w)
	if err != nil {
		return err
	}
	defer unlock()
	dest := p.removalPath(w)
	o, err := readOwner(dest + ".json")
	if err == nil {
		return matchRemovalOwner(o, w, recipe)
	}
	if !os.IsNotExist(err) {
		return err
	}
	_, err = p.inspectRemoval(ctx, w, recipe, force, dest)
	if errors.Is(err, errWorkspaceAbsent) {
		return nil
	}
	return err
}

func (p *Provisioner) lockRemoval(ctx context.Context, w *event.WorkspaceIntent) (func(), error) {
	if w == nil {
		return nil, errors.New("missing workspace binding")
	}
	if err := p.binding(w); err != nil {
		return nil, err
	}
	if err := privateDirectory(filepath.Join(p.root, "staging")); err != nil {
		return nil, err
	}
	return p.lock(ctx, filepath.Join(p.root, "staging", "workspace-"+w.ID+".lock"))
}

func (p *Provisioner) prepareRemoval(
	ctx context.Context,
	w *event.WorkspaceIntent,
	recipe string,
	force bool,
	dest string,
) error {
	o, err := p.inspectRemoval(ctx, w, recipe, force, dest)
	if err != nil {
		return err
	}
	return publishRemovalReceipt(dest, o)
}

func (p *Provisioner) inspectRemoval(
	ctx context.Context,
	w *event.WorkspaceIntent,
	recipe string,
	force bool,
	dest string,
) (owner, error) {
	if _, err := os.Lstat(dest); !os.IsNotExist(err) {
		return owner{}, errors.New("unowned workspace removal path; inspect manually")
	}
	if _, err := os.Lstat(w.Path); os.IsNotExist(err) {
		return owner{}, errWorkspaceAbsent
	} else if err != nil {
		return owner{}, err
	}
	if err := p.Verify(w, recipe); err != nil {
		return owner{}, err
	}
	if !force {
		if err := workspaceClean(ctx, w.Path); err != nil {
			return owner{}, fmt.Errorf("%w: %v", ErrWorkspaceDirty, err)
		}
	}
	o, err := readOwner(ownerPath(w.Path))
	if err != nil {
		return owner{}, err
	}
	return o, nil
}

func publishRemovalReceipt(dest string, o owner) error {
	// publish the receipt before moving anything. a crash before rename leaves
	// the original workspace intact, and retry verifies its marker again.
	f, err := os.CreateTemp(filepath.Dir(dest), "remove-receipt-*")
	if err != nil {
		return err
	}
	tmp := f.Name()
	if err := f.Close(); err != nil {
		return err
	}
	defer func() { _ = os.Remove(tmp) }()
	if err := writeOwner(tmp, o); err != nil {
		return err
	}
	if err := syncPath(tmp); err != nil {
		return err
	}
	if err := renameNoReplace(tmp, dest+".json"); err != nil {
		return err
	}
	if err := syncPath(filepath.Dir(dest)); err != nil {
		return err
	}
	return nil
}

func matchRemovalOwner(o owner, w *event.WorkspaceIntent, recipe string) error {
	if o.Kind != "workspace" || o.ID != w.ID || o.Request != w.RequestHash ||
		o.Endpoint != w.Endpoint ||
		!commitPattern.MatchString(o.Commit) ||
		o.Recipe != RecipeKey(w, o.Commit) ||
		o.Recipe != recipe {
		return errors.New("workspace removal ownership changed; inspect manually")
	}
	return nil
}

func (p *Provisioner) finishRemoval(
	ctx context.Context,
	w *event.WorkspaceIntent,
	dest string,
	force bool,
) error {
	if err := p.moveForRemoval(ctx, w, dest, force); err != nil {
		return err
	}
	if err := syncPath(filepath.Dir(w.Path)); err != nil {
		return err
	}
	if err := syncPath(filepath.Dir(dest)); err != nil {
		return err
	}
	if err := p.barrier("removing"); err != nil {
		return err
	}
	if err := plainDirectory(dest); os.IsNotExist(err) {
		return nil
	} else if err != nil {
		return err
	}
	if err := os.RemoveAll(dest); err != nil {
		return err
	}
	return syncPath(filepath.Dir(dest))
}

func workspaceClean(ctx context.Context, path string) error {
	if err := safeAdmin(filepath.Join(path, ".git")); err != nil {
		return err
	}
	if err := inspectIndex(ctx, path); err != nil {
		return err
	}
	status, err := removalGit(
		ctx,
		path,
		"status",
		"--porcelain=v1",
		"--untracked-files=all",
		"--ignored=matching",
		"--ignore-submodules=none",
	)
	if err != nil {
		return err
	}
	if status != "" {
		return errors.New("modified, untracked, or ignored files")
	}
	// the clone's selected baseline is safe even if remote refs were removed.
	o, err := readOwner(ownerPath(path))
	if err != nil {
		return err
	}
	out, err := removalGit(
		ctx,
		path,
		"rev-list",
		"--max-count=1",
		"--all",
		"--reflog",
		"HEAD",
		"--not",
		"--remotes",
		o.Commit,
	)
	if err != nil {
		return err
	}
	if strings.TrimSpace(out) != "" {
		return errors.New("commits not on any remote branch this clone knows")
	}
	return nil
}

// deletion inspection never fetches missing objects, even in a modified clone.
func removalGit(ctx context.Context, path string, args ...string) (string, error) {
	env := append(fixedEnvironment(), "GIT_NO_LAZY_FETCH=1")
	// inspect the tree we will delete, regardless of core.worktree.
	args = append([]string{
		"--git-dir=" + filepath.Join(path, ".git"),
		"--work-tree=" + path,
		"-c", "protocol.allow=never",
	}, args...)
	return runGit(ctx, path, env, fixedArgs(args...))
}

func (p *Provisioner) moveForRemoval(
	ctx context.Context,
	w *event.WorkspaceIntent,
	dest string,
	force bool,
) error {
	if _, err := os.Lstat(w.Path); os.IsNotExist(err) {
		return nil
	} else if err != nil {
		return err
	}
	o, err := readOwner(dest + ".json")
	if err != nil {
		return err
	}
	if err := p.Verify(w, o.Recipe); err != nil {
		return err
	}
	if !force {
		if err := workspaceClean(ctx, w.Path); err != nil {
			return fmt.Errorf("%w: %v", ErrWorkspaceDirty, err)
		}
	}
	return renameNoReplace(w.Path, dest)
}

// index flags can hide worktree edits from status; refuse that uncertainty.
func inspectIndex(ctx context.Context, path string) error {
	out, err := removalGit(ctx, path, "ls-files", "-v", "-z")
	if err != nil {
		return err
	}
	for entry := range strings.SplitSeq(out, "\x00") {
		if entry != "" && (entry[0] == 'S' || entry[0] >= 'a' && entry[0] <= 'z') {
			return errors.New("index flags that may hide local changes")
		}
	}
	return nil
}

// RemovalStarted reports a verified durable removal receipt. Once published,
// callers must not promise that a workspace will be retained.
func (p *Provisioner) RemovalStarted(
	ctx context.Context,
	w *event.WorkspaceIntent,
	recipe string,
) (bool, error) {
	unlock, err := p.lockRemoval(ctx, w)
	if err != nil {
		return false, err
	}
	defer unlock()
	o, err := readOwner(p.removalPath(w) + ".json")
	if os.IsNotExist(err) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if err := matchRemovalOwner(o, w, recipe); err != nil {
		return false, err
	}
	return true, nil
}
