package project

import (
	"bytes"
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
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

// establishContainers creates the managed directories. Older layouts
// also kept seeds/ and owners/; nothing reads them now.
func establishContainers(resolved string) error {
	for _, name := range []string{"repositories", "workspaces", "staging"} {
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

// lock serializes work on one managed resource, within this process and
// across processes sharing the managed root, through a lock file at path.
func (p *Provisioner) lock(ctx context.Context, path string) (func(), error) {
	p.mu.Lock()
	ch := p.locks[path]
	if ch == nil {
		ch = make(chan struct{}, 1)
		p.locks[path] = ch
	}
	p.mu.Unlock()
	select {
	case ch <- struct{}{}:
		release, err := lockFile(ctx, path)
		if err != nil {
			<-ch
			return nil, err
		}
		return func() { release(); <-ch }, nil

	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

func (p *Provisioner) cache(w *event.WorkspaceIntent) string {
	return filepath.Join(p.root, "repositories", w.EndpointHash+".git")
}

func (p *Provisioner) lockCache(ctx context.Context, w *event.WorkspaceIntent) (func(), error) {
	return p.lock(ctx, filepath.Join(p.root, "repositories", w.EndpointHash+".lock"))
}

func (p *Provisioner) binding(w *event.WorkspaceIntent) error {
	if w.Materialization != materialization {
		return errors.New(
			"unsupported managed workspace layout; preserve data and inspect with a compatible binary",
		)
	}
	d := Definition{
		Repository: w.Endpoint,
		BaseBranch: strings.TrimPrefix(w.BaseRef, "refs/heads/"),
	}
	if err := d.Validate(w.Alias); err != nil {
		return err
	}
	path, err := p.Path(w.ID)
	if err != nil || path != w.Path || w.EndpointHash != d.EndpointHash() ||
		w.Repository != d.Identity() ||
		w.Branch != "ev/task/"+w.ID {
		return errors.New("managed binding does not match owned paths and endpoint")
	}
	return privateDirectory(filepath.Join(p.root, "workspaces"))
}

// Select fetches the exact remote branch. Failed fetches never use stale refs.
func (p *Provisioner) Select(ctx context.Context, w *event.WorkspaceIntent) (string, error) {
	if err := p.binding(w); err != nil {
		return "", err
	}
	unlock, err := p.lockCache(ctx, w)
	if err != nil {
		return "", err
	}
	defer unlock()
	repo := p.cache(w)
	if err = p.ensureRepository(ctx, repo, w.Endpoint); err != nil {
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
	if len(commit) != 40 {
		return "", errors.New("unsupported Git object format; SHA-1 required")
	}
	if _, err := git(ctx, repo, "update-ref", "refs/ev/keep/"+w.ID, commit); err != nil {
		return "", err
	}
	// the caller records the commit next: its objects must survive a crash.
	if err := syncTree(repo); err != nil {
		return "", err
	}
	return commit, syncDirectory(filepath.Dir(repo))
}

func (p *Provisioner) ensureRepository(ctx context.Context, path, endpoint string) error {
	if _, err := os.Lstat(path); os.IsNotExist(err) {
		if err := p.initializeRepository(ctx, path, endpoint); err != nil {
			return err
		}
	}
	return validateRepository(ctx, path, endpoint)
}

// git keeps authentication/routing config but strips repository/config injection.
// Empty overrides disable every configured external checkout filter. Required
// filters are rejected rather than silently yielding an incomplete checkout.
func git(ctx context.Context, dir string, args ...string) (string, error) {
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

// command runs git in its own process group, so that cancellation also
// ends the helpers it starts.
func command(ctx context.Context, dir string, env, args []string) *exec.Cmd {
	cmd := exec.CommandContext(ctx, "git", args...)
	cmd.Dir, cmd.Env = dir, env
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Cancel = func() error { return syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
	cmd.WaitDelay = time.Second
	return cmd
}

func runGit(ctx context.Context, dir string, env, args []string) (string, error) {
	cmd := command(ctx, dir, env, args)
	var out boundedOutput
	cmd.Stdout = &out
	// Never expose stderr, which can contain credentials from helpers.
	err := cmd.Run()
	return out.String(), err
}

func (p *Provisioner) initializeRepository(ctx context.Context, path, endpoint string) error {
	staging := path + ".pending"
	if err := freshStage(staging); err != nil {
		return err
	}
	if _, err := git(
		ctx,
		filepath.Dir(path),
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
	return p.publish(staging, path)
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

func lockFile(ctx context.Context, path string) (func(), error) {
	file, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR|syscall.O_NOFOLLOW, 0o600)
	if err != nil {
		return nil, err
	}
	for {
		err := syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB)
		if err == nil {
			return func() { _ = file.Close() }, nil
		}
		if !errors.Is(err, syscall.EWOULDBLOCK) {
			_ = file.Close()
			return nil, err
		}
		select {
		case <-ctx.Done():
			_ = file.Close()
			return nil, ctx.Err()
		case <-time.After(20 * time.Millisecond):
		}
	}
}

// validateRepository checks that path is the managed cache of endpoint.
func validateRepository(ctx context.Context, path, endpoint string) error {
	if err := privateDirectory(path); err != nil {
		return err
	}
	if err := safeAdmin(path); err != nil {
		return err
	}
	out, err := git(
		ctx,
		path,
		"config",
		"--local",
		"--null",
		"--get-regexp",
		`^(core\.bare|ev\.managed|remote\.origin\.url)$`,
	)
	if err != nil {
		return errors.New("unowned managed cache; inspect it manually")
	}
	config := map[string]string{}
	for entry := range strings.SplitSeq(out, "\x00") {
		key, value, _ := strings.Cut(entry, "\n")
		config[key] = value
	}
	switch {
	case config["ev.managed"] != "1":
		return errors.New("unowned managed cache; inspect it manually")
	case config["core.bare"] != "true":
		return errors.New("managed cache is not a bare repository; inspect it manually")
	case config["remote.origin.url"] != endpoint:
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
