package project

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"syscall"

	"github.com/cirocosta/ev/internal/event"
)

var commitPattern = regexp.MustCompile(`^[0-9a-f]{40}$`)

const (
	materialization = "git-copy-v1"
	// recipePolicy is part of every recorded recipe key: keep it as is,
	// or recorded workspaces stop verifying.
	recipePolicy = "sha1;full-ancestry;raw-blobs;no-conversions;no-gitlinks;private-admin;v1"
)

// RecipeKey fixes source and content semantics, not copy acceleration or aliases.
func RecipeKey(w *event.WorkspaceIntent, commit string) string {
	h := sha256.New()
	for _, v := range []string{materialization, "git", w.Endpoint, commit, "sha1", recipePolicy} {
		_, _ = fmt.Fprintf(h, "%d:%s", len(v), v)
	}
	return hex.EncodeToString(h.Sum(nil))
}

// owner is the record a workspace keeps of the request that built it, at
// .git/ev-owner.json. Records of older layouts carry more fields
// (stage, destination, digest); they are ignored.
type owner struct {
	Kind     string `json:"kind"`
	ID       string `json:"id"`
	Request  string `json:"request"`
	Endpoint string `json:"endpoint"`
	Commit   string `json:"commit"`
	Recipe   string `json:"recipe"`
}

func ownerPath(workspace string) string {
	return filepath.Join(workspace, ".git", "ev-owner.json")
}

func readOwner(path string) (owner, error) {
	var o owner
	f, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return o, err
	}
	defer func() { _ = f.Close() }()
	if info, err := f.Stat(); err != nil || !info.Mode().IsRegular() {
		return o, errors.New("workspace ownership record is not a regular file")
	}
	err = json.NewDecoder(io.LimitReader(f, 64<<10)).Decode(&o)
	return o, err
}

func writeOwner(path string, o owner) error {
	data, err := json.Marshal(o)
	if err != nil {
		return err
	}
	return os.WriteFile(path, data, 0o600)
}

// Checkout materializes only the recorded selection, never a moving
// branch. A published workspace holds the agent's work: it is never
// rebuilt, and callers verify it.
func (p *Provisioner) Checkout(
	ctx context.Context,
	w *event.WorkspaceIntent,
	commit string,
	recipe string,
) error {
	if w.Materialization == "empty-v1" {
		if commit != "" || recipe != "" {
			return errors.New("empty workspace cannot have a Git recipe")
		}
		return p.checkoutEmpty(ctx, w)
	}
	return p.checkoutGit(ctx, w, commit, recipe)
}

func (p *Provisioner) checkoutGit(
	ctx context.Context,
	w *event.WorkspaceIntent,
	commit, recipe string,
) error {
	if !commitPattern.MatchString(commit) || recipe != RecipeKey(w, commit) {
		return errors.New("recorded materialization recipe changed")
	}
	if err := p.binding(w); err != nil {
		return err
	}
	stage := filepath.Join(p.root, "staging", "workspace-"+w.ID)
	unlock, err := p.lock(ctx, stage+".lock")
	if err != nil {
		return err
	}
	defer unlock()
	if published, err := p.published(w, recipe); published || err != nil {
		return err
	}
	if err := freshStage(stage); err != nil {
		return err
	}
	if err := p.build(ctx, w, commit, stage); err != nil {
		return err
	}
	return p.publish(stage, w.Path)
}

// published reports whether an earlier attempt published the workspace,
// and makes that rename durable. Whatever is at its path must verify.
func (p *Provisioner) published(w *event.WorkspaceIntent, recipe string) (bool, error) {
	if _, err := os.Lstat(w.Path); os.IsNotExist(err) {
		return false, nil
	} else if err != nil {
		return false, err
	}
	if err := p.Verify(w, recipe); err != nil {
		return false, err
	}
	return true, syncPath(filepath.Dir(w.Path))
}

// build makes an independent clone of the cache at commit in stage.
func (p *Provisioner) build(
	ctx context.Context,
	w *event.WorkspaceIntent,
	commit, stage string,
) error {
	if err := p.copyHistory(ctx, w, stage); err != nil {
		return err
	}
	// the one integrity check: the copied history of commit is complete.
	if _, err := fixedGit(
		ctx,
		stage,
		"fsck",
		"--connectivity-only",
		"--no-dangling",
		commit,
	); err != nil {
		return errors.New("selected Git history is invalid or incomplete")
	}
	if err := configureWorkspace(ctx, stage, w, commit); err != nil {
		return err
	}
	if err := refuseCollisions(ctx, stage, commit); err != nil {
		return err
	}
	if _, err := fixedGit(ctx, stage, "read-tree", "--reset", "-u", "HEAD"); err != nil {
		return err
	}
	return writeOwner(ownerPath(stage), owner{
		Kind:     "workspace",
		ID:       w.ID,
		Request:  w.RequestHash,
		Endpoint: w.Endpoint,
		Commit:   commit,
		Recipe:   RecipeKey(w, commit),
	})
}

// copyHistory clones the cache into stage without a checkout. A local
// clone copies the cache's object files, which fetch already verified,
// instead of repacking them: the workspace gets every base fetched from
// the endpoint, not only the pinned one. It holds the cache's lock
// against a fetch.
func (p *Provisioner) copyHistory(
	ctx context.Context,
	w *event.WorkspaceIntent,
	stage string,
) error {
	unlock, err := p.lockCache(ctx, w)
	if err != nil {
		return err
	}
	defer unlock()
	cache := p.cache(w)
	if err := safeAdmin(cache); err != nil {
		return err
	}
	_, err = fixedGit(
		ctx,
		filepath.Dir(stage),
		"clone",
		"--quiet",
		"--no-checkout",
		"--no-hardlinks",
		"--template=",
		"--",
		cache,
		stage,
	)
	return err
}

// Verify permits user edits, staging, commits and branch changes after publication.
func (p *Provisioner) Verify(w *event.WorkspaceIntent, recipe string) error {
	if w.Materialization == "empty-v1" {
		if recipe != "" {
			return errors.New("empty workspace cannot have a Git recipe")
		}
		return p.verifyEmpty(w)
	}
	if err := p.binding(w); err != nil {
		return err
	}
	if err := plainDirectory(w.Path); err != nil {
		return err
	}
	// the agent's own git work may make it shallow or add replacements;
	// only shared administration breaks its independence.
	if err := independentAdmin(filepath.Join(w.Path, ".git")); err != nil {
		return err
	}
	o, err := readOwner(ownerPath(w.Path))
	if err != nil {
		return err
	}
	if o.Kind != "workspace" || o.ID != w.ID || o.Request != w.RequestHash ||
		o.Endpoint != w.Endpoint ||
		o.Recipe != RecipeKey(w, o.Commit) || o.Recipe != recipe {
		return errors.New("workspace ownership changed; inspect manually")
	}
	return nil
}

func configureWorkspace(
	ctx context.Context,
	path string,
	w *event.WorkspaceIntent,
	commit string,
) error {
	if _, err := fixedGit(ctx, path, "update-ref", "refs/heads/"+w.Branch, commit); err != nil {
		return err
	}
	if _, err := fixedGit(ctx, path, "symbolic-ref", "HEAD", "refs/heads/"+w.Branch); err != nil {
		return err
	}
	// agents rebase on and diff against origin/<base> as in any clone.
	base := "refs/remotes/origin/" + strings.TrimPrefix(w.BaseRef, "refs/heads/")
	if _, err := fixedGit(ctx, path, "update-ref", base, commit); err != nil {
		return err
	}
	return writeConfig(path, w.Endpoint)
}

// writeConfig gives the workspace the configuration of an ordinary
// clone: a fetch refspec, reflogs, the repository's own hooks, and the
// case sensitivity of its filesystem.
func writeConfig(path, endpoint string) error {
	// endpoint validation excludes controls; escape the two Git quote metacharacters.
	url := "\"" + strings.NewReplacer("\\", "\\\\", "\"", "\\\"").Replace(endpoint) + "\""
	ignorecase, err := caseInsensitive(filepath.Join(path, ".git"))
	if err != nil {
		return err
	}
	config := "[core]\n repositoryformatversion = 0\n filemode = true\n bare = false\n logallrefupdates = true\n symlinks = true\n ignorecase = " + strconv.FormatBool(
		ignorecase,
	) + "\n autocrlf = false\n attributesfile = /dev/null\n fsmonitor = false\n[gc]\n auto = 0\n[maintenance]\n auto = false\n[remote \"origin\"]\n url = " + url + "\n fetch = +refs/heads/*:refs/remotes/origin/*\n"
	return os.WriteFile(filepath.Join(path, ".git", "config"), []byte(config), 0o600)
}

// caseInsensitive says whether dir's filesystem folds case, as git init
// probes it.
func caseInsensitive(dir string) (bool, error) {
	probe := filepath.Join(dir, "CaseProbe")
	if err := os.WriteFile(probe, nil, 0o600); err != nil {
		return false, err
	}
	defer func() { _ = os.Remove(probe) }()
	_, err := os.Lstat(filepath.Join(dir, "caseprobe"))
	return err == nil, nil
}

func fixedEnvironment() []string {
	return append(
		gitEnvironment(),
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_CONFIG_GLOBAL=/dev/null",
		"GIT_ATTR_NOSYSTEM=1",
		"GIT_NO_REPLACE_OBJECTS=1",
		"GIT_OPTIONAL_LOCKS=0",
	)
}

func fixedArgs(args ...string) []string {
	return append(
		[]string{
			"-c",
			"core.hooksPath=/dev/null",
			"-c",
			"core.fsmonitor=false",
			"-c",
			"core.attributesFile=/dev/null",
			"-c",
			"core.autocrlf=false",
			"-c",
			"core.symlinks=true",
			"-c",
			"core.filemode=true",
			"-c",
			"core.ignorecase=false",
			"-c",
			"core.protectHFS=true",
			"-c",
			"core.protectNTFS=true",
			"-c",
			"gc.auto=0",
			"-c",
			"maintenance.auto=false",
		},
		args...)
}

// fixedGit runs a local command without system or global configuration,
// so no hook or external filter runs, and with Git's checks against tree
// paths that alias .git on any filesystem. Checkout applies a tree's
// attributes as any clone does.
func fixedGit(ctx context.Context, dir string, args ...string) (string, error) {
	return runGit(ctx, dir, fixedEnvironment(), fixedArgs(args...))
}

var errCollision = errors.New(
	"the tree has paths that collide on this case-insensitive filesystem; use a case-sensitive volume",
)

// refuseCollisions refuses a tree whose paths differ only in case where
// the filesystem folds case: checkout would silently drop one of them.
func refuseCollisions(ctx context.Context, stage, commit string) error {
	folds, err := caseInsensitive(filepath.Join(stage, ".git"))
	if err != nil || !folds {
		return err
	}
	cmd := command(
		ctx,
		stage,
		fixedEnvironment(),
		fixedArgs("ls-tree", "-r", "-z", "--name-only", "--full-tree", commit),
	)
	out, err := cmd.StdoutPipe()
	if err != nil {
		return err
	}
	if err := cmd.Start(); err != nil {
		return err
	}
	collision := scanCollisions(out)
	if collision != nil {
		_ = cmd.Cancel()
	}
	return errors.Join(collision, cmd.Wait())
}

func scanCollisions(r io.Reader) error {
	scan := bufio.NewScanner(r)
	scan.Buffer(make([]byte, 4096), 1<<20)
	scan.Split(func(data []byte, atEOF bool) (int, []byte, error) {
		if i := bytes.IndexByte(data, 0); i >= 0 {
			return i + 1, data[:i], nil
		}
		if atEOF && len(data) > 0 {
			return len(data), data, nil
		}
		return 0, nil, nil
	})
	seen := map[string]string{}
	for scan.Scan() {
		if collides(scan.Text(), seen) {
			return errCollision
		}
	}
	return scan.Err()
}

// collides records path and its leading directories by folded name and
// reports whether one of them was seen with a different case.
func collides(path string, seen map[string]string) bool {
	for i := 0; i <= len(path); i++ {
		if i < len(path) && path[i] != '/' {
			continue
		}
		prefix := path[:i]
		key := strings.ToLower(prefix)
		if prior, ok := seen[key]; ok && prior != prefix {
			return true
		}
		seen[key] = prefix
	}
	return false
}
