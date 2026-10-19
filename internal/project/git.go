package project

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// Provisioner owns only Git resources, never session state or journals.
// Callers must durably record intent and selected commit before Checkout.
type Provisioner struct {
	root       string
	mu         sync.Mutex
	locks      map[string]chan struct{}
	copyOnly   bool
	checkpoint func(string) error
}

// NewProvisioner establishes a canonical private managed root.
func NewProvisioner(root string) (*Provisioner, error) {
	if !filepath.IsAbs(root) {
		return nil, errors.New("managed state root must be absolute")
	}
	if err := os.MkdirAll(root, 0o700); err != nil {
		return nil, err
	}
	resolved, err := filepath.EvalSymlinks(root)
	if err != nil {
		return nil, err
	}
	if err := privateDirectory(resolved); err != nil {
		return nil, err
	}
	if err := establishContainers(resolved); err != nil {
		return nil, err
	}
	if err := syncDirectory(resolved); err != nil {
		return nil, err
	}
	if err := syncDirectory(filepath.Dir(resolved)); err != nil {
		return nil, err
	}
	return &Provisioner{root: resolved, locks: make(map[string]chan struct{})}, nil
}

func establishContainers(resolved string) error {
	for _, name := range []string{"repositories", "workspaces", "seeds", "staging", "owners"} {
		path := filepath.Join(resolved, name)
		if err := os.Mkdir(path, 0o700); err != nil && !os.IsExist(err) {
			return err
		}
		if err := privateDirectory(path); err != nil {
			return err
		}
	}
	return nil
}

// Path returns the contained deterministic workspace path for a validated ID.
func (p *Provisioner) Path(id string) (string, error) {
	if !event.ValidID(id) {
		return "", errors.New("invalid managed session id")
	}
	return filepath.Join(p.root, "workspaces", id), nil
}

func plainDirectory(path string) error {
	info, err := os.Lstat(path)
	if err != nil {
		return err
	}
	if !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
		return errors.New("managed path is not an owned directory; inspect it manually")
	}
	return nil
}

func (p *Provisioner) lock(ctx context.Context, hash string) (func(), error) {
	p.mu.Lock()
	ch := p.locks[hash]
	if ch == nil {
		ch = make(chan struct{}, 1)
		p.locks[hash] = ch
	}
	p.mu.Unlock()
	select {
	case ch <- struct{}{}:
		release, err := lockRepository(ctx, filepath.Join(p.root, "repositories", hash+".lock"))
		if err != nil {
			<-ch
			return nil, err
		}
		return func() { release(); <-ch }, nil

	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

func (p *Provisioner) binding(w *event.WorkspaceIntent) (string, error) {
	if w.Materialization != "git-copy-v1" {
		return "", errors.New(
			"unsupported managed workspace layout; preserve data and inspect with a compatible binary",
		)
	}
	d := Definition{
		Repository: w.Endpoint,
		BaseBranch: strings.TrimPrefix(w.BaseRef, "refs/heads/"),
	}
	if err := d.Validate(w.Alias); err != nil {
		return "", err
	}
	path, err := p.Path(w.ID)
	if err != nil || path != w.Path || w.EndpointHash != d.EndpointHash() ||
		w.Repository != d.Identity() ||
		w.Branch != "ev/task/"+w.ID {
		return "", errors.New("managed binding does not match owned paths and endpoint")
	}
	if err := privateDirectory(filepath.Join(p.root, "workspaces")); err != nil {
		return "", err
	}
	return filepath.Join(p.root, "repositories", w.EndpointHash+".git"), nil
}

// Select fetches the exact remote branch. Failed fetches never use stale refs.
func (p *Provisioner) Select(ctx context.Context, w *event.WorkspaceIntent) (string, error) {
	repo, err := p.binding(w)
	if err != nil {
		return "", err
	}
	unlock, err := p.lock(ctx, w.EndpointHash)
	if err != nil {
		return "", err
	}
	defer unlock()
	if err = ensureRepository(ctx, repo, w.Endpoint); err != nil {
		return "", err
	}
	ref := "refs/remotes/origin/" + strings.TrimPrefix(w.BaseRef, "refs/heads/")
	if _, err = git(
		ctx,
		repo,
		"fetch",
		"--no-tags",
		"--no-recurse-submodules",
		w.Endpoint,
		"+"+w.BaseRef+":"+ref,
	); err != nil {
		return "", errors.New("project fetch failed; check repository access and base branch")
	}
	commit, err := git(ctx, repo, "rev-parse", "--verify", ref+"^{commit}")
	if err != nil {
		return "", err
	}
	commit = strings.TrimSpace(commit)
	if _, err := git(ctx, repo, "update-ref", "refs/ev/keep/"+w.ID, commit); err != nil {
		return "", err
	}
	if len(commit) != 40 {
		return "", errors.New("unsupported Git object format; SHA-1 required")
	}
	if err := safeAdmin(ctx, repo); err != nil {
		return "", err
	}
	if err := p.syncAcquisition(ctx, repo); err != nil {
		return "", err
	}
	return commit, nil
}

func (p *Provisioner) syncAcquisition(ctx context.Context, repo string) error {
	if err := p.barrier("acquisition"); err != nil {
		return err
	}
	if err := p.syncAcquisitionContents(ctx, repo); err != nil {
		return err
	}
	if err := p.barrier("acquisition-sync-parent"); err != nil {
		return err
	}
	return syncDirectory(filepath.Dir(repo))
}

func ensureRepository(ctx context.Context, path, endpoint string) error {
	if _, err := os.Lstat(path); os.IsNotExist(err) {
		if err := initializeRepository(ctx, path, endpoint); err != nil {
			return err
		}
	}

	return validateRepository(ctx, path, endpoint)
}

// Checkout materializes only the recorded selection, never a moving branch.
func (p *Provisioner) Checkout(
	ctx context.Context,
	w *event.WorkspaceIntent,
	commit string,
	recipe string,
) error {
	key := RecipeKey(w, commit)
	if recipe != key {
		return errors.New("recorded materialization recipe changed")
	}
	if _, err := p.binding(w); err != nil {
		return err
	}
	if _, err := os.Lstat(w.Path); err == nil {
		if err := p.Verify(ctx, w, recipe); err != nil {
			return err
		}
		return p.syncPublished(ctx, w.Path)
	} else if !os.IsNotExist(err) {
		return err
	}
	return p.materialize(ctx, w, commit, key)
}

// Verify permits user edits, staging, commits and branch changes after publication.
func (p *Provisioner) Verify(ctx context.Context, w *event.WorkspaceIntent, recipe string) error {
	if _, err := p.binding(w); err != nil {
		return err
	}
	return verifyPublished(ctx, w, recipe)
}

// git keeps authentication/routing config but strips repository/config injection.
// Empty overrides disable every configured external checkout filter. Required
// filters are rejected rather than silently yielding an incomplete checkout.
func git(ctx context.Context, dir string, args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	prefix := []string{
		"-c",
		"core.hooksPath=/dev/null", "-c", "core.fsmonitor=false",
		"-c",
		"init.templateDir=",
		"-c",
		"submodule.recurse=false",
		"-c",
		"protocol.allow=never",
		"-c",
		"protocol.https.allow=always",
		"-c",
		"protocol.ssh.allow=always",
		"-c",
		"protocol.file.allow=always",
		"-c",
		"http.followRedirects=false",
		"-c",
		"gc.auto=0", "-c", "maintenance.auto=false",
	}
	env := gitEnvironment()
	filters, err := filterOverrides(ctx, dir, env, prefix)
	if err != nil {
		return "", err
	}
	return runGit(ctx, dir, env, append(append(prefix, filters...), args...))
}

func gitEnvironment() []string {
	var env []string
	for _, entry := range os.Environ() {
		if !strings.HasPrefix(entry, "GIT_") {
			env = append(env, entry)
		}
	}
	return append(env, "GIT_TERMINAL_PROMPT=0")
}

func filterOverrides(ctx context.Context, dir string, env, prefix []string) ([]string, error) {
	out, err := runGit(
		ctx,
		dir,
		env,
		append(
			prefix,
			"config",
			"--name-only",
			"--get-regexp",
			`^filter\..*\.(clean|smudge|process|required)$`,
		),
	)
	if err != nil && out == "" { // git config exits 1 for no matching keys.
		var exit *exec.ExitError
		if !errors.As(err, &exit) || exit.ExitCode() != 1 {
			return nil, err
		}
	}
	var overrides []string
	for key := range strings.SplitSeq(strings.TrimSpace(out), "\n") {
		if key == "" {
			continue
		}
		if err := checkFilter(ctx, dir, env, prefix, key); err != nil {
			return nil, err
		}
		overrides = append(overrides, "-c", key+"=")
	}
	return overrides, nil
}

type boundedOutput struct{ bytes.Buffer }

func (b *boundedOutput) Write(data []byte) (int, error) {
	if b.Len()+len(data) > 1<<20 {
		return 0, errors.New("git output exceeds limit")
	}
	return b.Buffer.Write(data)
}

func runGit(ctx context.Context, dir string, env, args []string) (string, error) {
	cmd := exec.CommandContext(ctx, "git", args...)
	cmd.Dir, cmd.Env = dir, env
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Cancel = func() error { return syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
	cmd.WaitDelay = time.Second
	var out boundedOutput
	cmd.Stdout = &out
	// Never expose stderr, which can contain credentials from helpers.
	err := cmd.Run()
	return out.String(), err
}

// freshStaging creates path's empty staging directory. A leftover one
// has ambiguous initialization state: never adopt or delete it. Callers
// hold the endpoint's lock, so it is what an interrupted initialization
// left; set it aside and start over.
func freshStaging(path string) (string, error) {
	staging := path + ".pending"
	err := os.Mkdir(staging, 0o700)
	if os.IsExist(err) {
		aside := path + ".abandoned-" + strconv.FormatInt(time.Now().UnixNano(), 36)
		if err := os.Rename(staging, aside); err != nil {
			return "", fmt.Errorf("set aside interrupted repository staging: %w", err)
		}
		err = os.Mkdir(staging, 0o700)
	}
	if err != nil {
		return "", fmt.Errorf("managed repository staging is unavailable: %w", err)
	}
	return staging, nil
}

func initializeRepository(ctx context.Context, path, endpoint string) error {
	staging, err := freshStaging(path)
	if err != nil {
		return err
	}
	if _, err := git(
		ctx,
		"",
		"init",
		"--bare",
		"--object-format=sha1",
		"--template=",
		staging,
	); err != nil {
		return err
	}
	if _, err := git(ctx, staging, "config", "remote.origin.url", endpoint); err != nil {
		return err
	}
	if _, err := git(ctx, staging, "config", "ev.managed", "1"); err != nil {
		return err
	}
	if err := syncTree(ctx, staging); err != nil {
		return err
	}
	if err := publishDirectory(staging, path); err != nil {
		return err
	}
	dir, err := os.Open(filepath.Dir(path))
	if err != nil {
		return err
	}
	err = dir.Sync()
	_ = dir.Close()
	if err != nil {
		return err
	}
	return nil
}

// Boundary resolves a cwd to the deterministic workspace ID, not to authority.
// The manager must still find and verify its recorded ready owner binding.
func (p *Provisioner) Boundary(cwd string) (string, string, error) {
	resolved, err := filepath.EvalSymlinks(cwd)
	if err != nil {
		return "", "", err
	}
	root := filepath.Join(p.root, "workspaces")
	rel, err := filepath.Rel(root, resolved)
	if err != nil || !filepath.IsLocal(rel) {
		lexical, e := filepath.Rel(root, cwd)
		if e == nil && filepath.IsLocal(lexical) {
			return "", "", errors.New("cwd escapes managed boundary")
		}
		return "", "", nil
	}
	id := strings.SplitN(rel, string(filepath.Separator), 2)[0]
	if !event.ValidID(id) {
		return "", "", errors.New("cwd has an ambiguous managed association")
	}
	path, _ := p.Path(id)
	if err := plainDirectory(path); err != nil {
		return "", "", err
	}
	return id, path, nil
}

func checkFilter(ctx context.Context, dir string, env, prefix []string, key string) error {
	if strings.HasSuffix(key, ".required") {
		value, e := runGit(ctx, dir, env, append(prefix, "config", "--bool", "--get", key))
		if e != nil || strings.TrimSpace(value) == "true" {
			return errors.New(
				"required Git checkout filters are unsupported; configure a filter-free repository",
			)
		}
	}
	return nil
}

func lockRepository(ctx context.Context, path string) (func(), error) {
	d, err := openDirectory(filepath.Dir(path))
	if err != nil {
		return nil, err
	}
	defer d.close()
	file, err := openRegularAt(d, filepath.Base(path), syscall.O_CREAT|syscall.O_RDWR, 0o600)
	if err != nil {
		return nil, err
	}
	if err := waitRepositoryLock(ctx, file); err != nil {
		_ = file.Close()
		return nil, err
	}
	return func() { _ = file.Close() }, nil
}

func waitRepositoryLock(ctx context.Context, file *os.File) error {
	for {
		err := syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB)
		if err == nil {
			return nil
		}
		if !errors.Is(err, syscall.EWOULDBLOCK) {
			return err
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(20 * time.Millisecond):
		}
	}
}

func validateRepository(ctx context.Context, path, endpoint string) error {
	if err := privateDirectory(path); err != nil {
		return err
	}
	if err := safeAdmin(ctx, path); err != nil {
		return err
	}
	marker, err := git(ctx, path, "config", "--local", "--get", "ev.managed")
	if err != nil || strings.TrimSpace(marker) != "1" {
		return errors.New("unowned managed cache; inspect it manually")
	}
	bare, err := git(ctx, path, "rev-parse", "--is-bare-repository")
	if err != nil || strings.TrimSpace(bare) != "true" {
		return errors.New("managed cache is not a bare repository; inspect it manually")
	}
	endpointRead, err := git(ctx, path, "config", "--local", "--get", "remote.origin.url")
	if err != nil || strings.TrimSpace(endpointRead) != endpoint {
		return errors.New("managed cache endpoint changed; inspect it manually")
	}
	return nil
}

func privateDirectory(path string) error {
	if err := plainDirectory(path); err != nil {
		return err
	}
	info, err := os.Stat(path)
	if err != nil {
		return err
	}
	if info.Mode().Perm()&0o077 != 0 {
		return errors.New("managed directory must be private (mode 0700); correct its permissions")
	}
	return nil
}
