package session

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
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/project"
)

func projectGit(t *testing.T, dir string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Env = append(
		os.Environ(),
		"GIT_CONFIG_GLOBAL=/dev/null",
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_AUTHOR_NAME=test",
		"GIT_AUTHOR_EMAIL=test@example.com",
		"GIT_COMMITTER_NAME=test",
		"GIT_COMMITTER_EMAIL=test@example.com",
	)
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %v: %s", args, err, out)
	}
	return strings.TrimSpace(string(out))
}

func managedManager(t *testing.T) (*Manager, Deps, ProjectRequest, string) {
	t.Helper()
	root := t.TempDir()
	origin := filepath.Join(root, "origin")
	projectGit(t, root, "init", "-b", "main", origin)
	projectGit(t, origin, "commit", "--allow-empty", "-m", "initial")
	commit := projectGit(t, origin, "rev-parse", "HEAD")
	settings := filepath.Join(root, "settings.json")
	d := project.Definition{Repository: origin, BaseBranch: "main"}
	data, _ := json.Marshal(map[string]any{"projects": map[string]project.Definition{"test": d}})
	if err := os.WriteFile(settings, data, 0o600); err != nil {
		t.Fatal(err)
	}
	provisioner, err := project.NewProvisioner(filepath.Join(root, "state"))
	if err != nil {
		t.Fatal(err)
	}
	deps := Deps{
		Dir:             filepath.Join(root, "sessions"),
		Projects:        provisioner,
		ProjectSettings: settings,
	}
	m, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Shutdown() })
	return m, deps, ProjectRequest{
		ID:           strings.Repeat("a", 32),
		Alias:        "test",
		Repository:   d.Identity(),
		EndpointHash: d.EndpointHash(),
	}, commit
}

func TestProjectCreateRetryRestartAndMissing(t *testing.T) {
	m, deps, request, commit := managedManager(t)
	s, err := m.CreateProject(context.Background(), request, os.Environ())
	if err != nil {
		t.Fatal(err)
	}
	info := s.Info()
	if info.Provisioning == nil || info.Provisioning.Commit != commit || !info.Provisioning.Ready {
		t.Fatalf("bad binding: %+v", info)
	}
	if err := os.WriteFile(deps.ProjectSettings, []byte("broken"), 0o600); err != nil {
		t.Fatal(err)
	}
	again, err := m.CreateProject(context.Background(), request, nil)
	if err != nil || again != s {
		t.Fatalf("retry: %v", err)
	}
	changed := request
	changed.Settings.Model = "changed"
	if _, err := m.CreateProject(context.Background(), changed, nil); err == nil {
		t.Fatal("conflicting id accepted")
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	resumed, err := restarted.Get(request.ID)
	if err != nil {
		t.Fatal(err)
	}
	if resumed.Info().Provisioning.Commit != commit {
		t.Fatal("resume changed base")
	}
	if err := os.Rename(info.Cwd, info.Cwd+".missing"); err != nil {
		t.Fatal(err)
	}
	// the log stays readable; new work is refused.
	if _, err := restarted.Get(request.ID); err != nil {
		t.Fatalf("a missing workspace hid the session: %v", err)
	}
	if err := resumed.Submit("client", event.Input{}); err == nil {
		t.Fatal("submit with missing workspace accepted")
	}
	_ = restarted.Shutdown()
	reloaded, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = reloaded.Shutdown() }()
	loaded, err := reloaded.Get(request.ID)
	if err != nil {
		t.Fatalf("a missing workspace hid the session after a restart: %v", err)
	}
	if err := loaded.Submit(
		"client",
		event.Input{ID: event.NewID(), Text: "go", Mode: event.Queue},
	); err == nil {
		t.Fatal("submit with missing workspace accepted after a restart")
	}
}

func TestProjectConcurrentDuplicateAndCwdConflict(t *testing.T) {
	m, _, request, _ := managedManager(t)
	var wg sync.WaitGroup
	results := make(chan *Session, 8)
	for range 8 {
		wg.Go(func() {
			s, err := m.CreateProject(context.Background(), request, nil)
			if err != nil {
				t.Error(err)
				return
			}
			results <- s
		})
	}
	wg.Wait()
	close(results)
	var first *Session
	for s := range results {
		if first == nil {
			first = s
		}
		if first != s {
			t.Fatal("duplicate runtime published")
		}
	}
	if first == nil {
		t.Fatal("no result")
	}
	if _, err := m.Create(request.ID, t.TempDir(), nil, event.Settings{}, nil); err == nil {
		t.Fatal("cwd reuse of project id accepted")
	}
}

func TestProjectWaiterCancellationAndActiveReadGates(t *testing.T) {
	m, _, request, _ := managedManager(t)
	// Hold endpoint maintenance so the originating attempt durably records
	// intent, then waits in cancellable Git coordination outside manager locks.
	// A separate process lock uses the same on-disk exclusion protocol.
	path, _ := m.deps.Projects.Path(request.ID)
	lockPath := filepath.Join(
		filepath.Dir(filepath.Dir(path)),
		"repositories",
		request.EndpointHash+".lock",
	)
	lock := holdProjectLock(t, lockPath)
	defer lock()
	origin, cancel := context.WithCancel(context.Background())
	result := make(chan error, 1)
	go func() { _, err := m.CreateProject(origin, request, nil); result <- err }()
	deadline := time.Now().Add(5 * time.Second)
	for {
		info, err := m.Describe(request.ID)
		if err == nil && info.Provisioning != nil {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("intent not recorded")
		}
		time.Sleep(time.Millisecond)
	}
	if _, err := m.Get(request.ID); !errors.Is(err, ErrProvisioning) {
		t.Fatalf("active Get: %v", err)
	}
	if _, err := m.List(); err != nil {
		t.Fatal(err)
	}
	waiter, stop := context.WithCancel(context.Background())
	stop()
	if _, err := m.CreateProject(waiter, request, nil); !errors.Is(err, context.Canceled) {
		t.Fatalf("waiter: %v", err)
	}
	cancel()
	select {
	case err := <-result:
		if err == nil {
			t.Fatal("origin cancellation ignored")
		}
	case <-time.After(5 * time.Second):
		t.Fatal("origin did not stop")
	}
	lock()
	if _, err := m.CreateProject(context.Background(), request, nil); err != nil {
		t.Fatal(err)
	}
}

func holdProjectLock(t *testing.T, path string) func() {
	t.Helper()
	file, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		t.Fatal(err)
	}
	if err := syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		t.Fatal(err)
	}
	var once sync.Once
	return func() { once.Do(func() { _ = file.Close() }) }
}

func TestManagedCwdDiscoveryPersistsForChildAndNew(t *testing.T) {
	m, deps, request, _ := managedManager(t)
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	root := s.Info().Cwd
	poison := filepath.Join(filepath.Dir(root), "AGENTS.md")
	if err := os.WriteFile(poison, []byte("state ancestor poison"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(root, "AGENTS.md"),
		[]byte("owned root instruction"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	childID, newID := strings.Repeat("b", 32), strings.Repeat("c", 32)
	for _, test := range []struct {
		id     string
		parent *event.Parent
	}{{childID, &event.Parent{Session: request.ID, Call: "test"}}, {newID, nil}} {
		child, err := m.Create(test.id, root, nil, event.Settings{}, test.parent)
		if err != nil {
			t.Fatal(err)
		}
		child.mu.Lock()
		info := child.state.Session
		child.mu.Unlock()
		if info.Discovery == nil || info.Discovery.Owner != request.ID || info.Workspace != nil {
			t.Fatalf("bad discovery context: %+v", info)
		}
		if strings.Contains(info.Instructions, "state ancestor poison") ||
			!strings.Contains(info.Instructions, "owned root instruction") {
			t.Fatalf("bad instructions: %q", info.Instructions)
		}
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	// a subagent observed again after a restart is created again: that
	// returns it, through the managed gate, instead of failing.
	again, err := restarted.Create(
		childID, root, nil, event.Settings{}, &event.Parent{Session: request.ID, Call: "test"},
	)
	if err != nil || again.Info().ID != childID {
		t.Fatalf("re-creating a managed child after a restart: %v", err)
	}
	for _, id := range []string{childID, newID} {
		child, err := restarted.Get(id)
		if err != nil {
			t.Fatal(err)
		}
		if child.Info().Discovery == nil {
			t.Fatal("discovery context lost on replay")
		}
	}
	if err := os.Rename(root, root+".missing"); err != nil {
		t.Fatal(err)
	}
	child, err := restarted.Get(childID)
	if err != nil {
		t.Fatalf("a missing workspace hid the session: %v", err)
	}
	if err := child.Submit(
		"client",
		event.Input{ID: event.NewID(), Text: "go", Mode: event.Queue},
	); err == nil {
		t.Fatal("managed child accepted work without its workspace")
	}
}

func TestProjectSelectedRetryIgnoresCatalogAndMovingBase(t *testing.T) {
	m, deps, request, commit := managedManager(t)
	p, err := m.projectJournal(request)
	if err != nil {
		t.Fatal(err)
	}
	w := p.state.Session.Workspace
	selected, err := deps.Projects.Select(context.Background(), w)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.append(
		event.Event{
			Type: event.TypeWorkspaceBase,
			WorkspaceBase: &event.WorkspaceBase{
				Commit:    selected,
				RecipeKey: project.RecipeKey(w, selected),
			},
		},
	); err != nil {
		t.Fatal(err)
	}
	_ = p.close()
	projectGit(t, w.Endpoint, "commit", "--allow-empty", "-m", "moving base")
	if err := os.WriteFile(deps.ProjectSettings, []byte("broken"), 0o600); err != nil {
		t.Fatal(err)
	}
	// Recreate the manager to exercise takeover from the durable selected prefix.
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	s, err := restarted.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	if got := projectGit(t, s.Info().Cwd, "rev-parse", "HEAD"); got != commit {
		t.Fatalf("reselected base: %s", got)
	}
}

func TestProjectShutdownCancelsAndJoins(t *testing.T) {
	m, _, request, _ := managedManager(t)
	path, _ := m.deps.Projects.Path(request.ID)
	release := holdProjectLock(
		t,
		filepath.Join(
			filepath.Dir(filepath.Dir(path)),
			"repositories",
			request.EndpointHash+".lock",
		),
	)
	defer release()
	result := make(chan error, 1)
	go func() { _, err := m.CreateProject(context.Background(), request, nil); result <- err }()
	deadline := time.Now().Add(5 * time.Second)
	for {
		info, err := m.Describe(request.ID)
		if err == nil && info.Workspace != nil {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("no durable intent")
		}
		time.Sleep(time.Millisecond)
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	select {
	case err := <-result:
		if err == nil {
			t.Fatal("shutdown attempt succeeded")
		}
	case <-time.After(time.Second):
		t.Fatal("shutdown did not join")
	}
	recovered, err := recoverPending(m.path(request.ID))
	if err != nil {
		t.Fatal("shutdown retained journal writer", err)
	}
	_ = recovered.close()
	if _, err := m.CreateProject(context.Background(), request, nil); !errors.Is(err, ErrClosed) {
		t.Fatalf("closed manager: %v", err)
	}
}

func TestProjectProcessInterruption(t *testing.T) {
	if os.Getenv("EV_105_PROCESS_HELPER") == "1" {
		processCheckpoint(t)
		return
	}
	for _, phase := range []string{"intent", "base", "checkout"} {
		t.Run(phase, func(t *testing.T) {
			m, deps, request, original := managedManager(t)
			path, _ := deps.Projects.Path(request.ID)
			stateRoot := filepath.Dir(filepath.Dir(path))
			cmd := exec.Command(os.Args[0], "-test.run=^TestProjectProcessInterruption$")
			cmd.Env = append(
				os.Environ(),
				"EV_105_PROCESS_HELPER=1",
				"EV_105_PHASE="+phase,
				"EV_105_STATE="+stateRoot,
				"EV_105_LOGS="+deps.Dir,
				"EV_105_SETTINGS="+deps.ProjectSettings,
			)
			stdout, err := cmd.StdoutPipe()
			if err != nil {
				t.Fatal(err)
			}
			cmd.Stderr = os.Stderr
			if err := cmd.Start(); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = cmd.Process.Kill() })
			reached := make(chan bool, 1)
			go func() {
				scanner := bufio.NewScanner(stdout)
				for scanner.Scan() {
					if scanner.Text() == "checkpoint" {
						reached <- true
						return
					}
				}
				reached <- false
			}()
			select {
			case ok := <-reached:
				if !ok {
					_ = cmd.Wait()
					t.Fatal("child failed before checkpoint")
				}
			case <-time.After(10 * time.Second):
				_ = cmd.Process.Kill()
				_ = cmd.Wait()
				t.Fatal("child checkpoint timeout")
			}
			catalog, err := project.Load(deps.ProjectSettings)
			if err != nil {
				t.Fatal(err)
			}
			endpoint := catalog[request.Alias].Repository
			projectGit(t, endpoint, "commit", "--allow-empty", "-m", "moving")
			moved := projectGit(t, endpoint, "rev-parse", "HEAD")
			if err := cmd.Process.Kill(); err != nil {
				t.Fatal(err)
			}
			_ = cmd.Wait()
			s, err := m.CreateProject(context.Background(), request, nil)
			if err != nil {
				t.Fatal(err)
			}
			want := original
			if phase == "intent" {
				want = moved
			}
			if got := s.Info().Provisioning.Commit; got != want {
				t.Fatalf("after kill selected %s want %s", got, want)
			}
		})
	}
}

func processCheckpoint(t *testing.T) {
	p, err := project.NewProvisioner(os.Getenv("EV_105_STATE"))
	if err != nil {
		t.Fatal(err)
	}
	m, err := NewManager(
		Deps{
			Dir:             os.Getenv("EV_105_LOGS"),
			Projects:        p,
			ProjectSettings: os.Getenv("EV_105_SETTINGS"),
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	catalog, err := project.Load(m.deps.ProjectSettings)
	if err != nil {
		t.Fatal(err)
	}
	d := catalog["test"]
	request := ProjectRequest{
		ID:           strings.Repeat("a", 32),
		Alias:        "test",
		Repository:   d.Identity(),
		EndpointHash: d.EndpointHash(),
	}
	journal, err := m.projectJournal(request)
	if err != nil {
		t.Fatal(err)
	}
	if os.Getenv("EV_105_PHASE") != "intent" {
		w := journal.state.Session.Workspace
		base, err := p.Select(context.Background(), w)
		if err != nil {
			t.Fatal(err)
		}
		if err := journal.append(
			event.Event{
				Type: event.TypeWorkspaceBase,
				WorkspaceBase: &event.WorkspaceBase{
					Commit:    base,
					RecipeKey: project.RecipeKey(w, base),
				},
			},
		); err != nil {
			t.Fatal(err)
		}
		if os.Getenv("EV_105_PHASE") == "checkout" {
			if err := p.Checkout(
				context.Background(),
				w,
				base,
				project.RecipeKey(w, base),
			); err != nil {
				t.Fatal(err)
			}
		}
	}
	fmt.Println("checkpoint")
	time.Sleep(time.Hour)
}

func TestManagedChildRequiresRecordedReadyOwner(t *testing.T) {
	m, deps, request, _ := managedManager(t)
	owner, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	id := strings.Repeat("b", 32)
	child, err := m.Create(id, owner.Info().Cwd, nil, event.Settings{}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(m.path(request.ID))
	if err != nil {
		t.Fatal(err)
	}
	first := strings.SplitN(string(data), "\n", 2)[0] + "\n"
	if err := os.WriteFile(m.path(request.ID), []byte(first), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := verifyManagedBinding(
		&deps,
		child.state.Session,
		child.state.Workspace,
	); err == nil {
		t.Fatal("child accepted an owner without a ready event")
	}
}

func TestProjectEmptyRecoveryRetainsLockedJournal(t *testing.T) {
	m, _, request, _ := managedManager(t)
	path := m.path(request.ID)
	empty, err := createPending(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := empty.close(); err != nil {
		t.Fatal(err)
	}
	before, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	recovered, err := m.projectJournal(request)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = recovered.close() }()
	after, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if !os.SameFile(before, after) {
		t.Fatal("empty recovery replaced its exclusively locked inode")
	}
	if _, err := recoverPending(path); err == nil {
		t.Fatal("recovery released the writer reservation")
	}
}

func TestProjectProgressNeverBlocksOwner(t *testing.T) {
	listener := make(chan string)
	done := make(chan struct{})
	go func() { notifyProject([]chan<- string{listener}, "phase"); close(done) }()
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("progress consumer blocked journal owner")
	}
}

func TestReadyProjectPeekStatusAfterRestart(t *testing.T) {
	m, deps, request, _ := managedManager(t)
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	before := s.Info()
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	for range 2 {
		info, err := restarted.Describe(request.ID)
		if err != nil {
			t.Fatal(err)
		}
		if info.Status != before.Status || info.Status != StatusIdle ||
			info.Provisioning == nil || !info.Provisioning.Ready {
			t.Fatalf("ready stored session differs from loaded status %q: %+v", before.Status, info)
		}
	}
}

func TestProjectRetryKeepsFirstResolvedSettings(t *testing.T) {
	m, deps, request, _ := managedManager(t)
	first := event.Settings{Provider: "chat", Model: "first"}
	request.ResolveSettings = func() (event.Settings, error) { return first, nil }
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	second := event.Settings{Provider: "chat", Model: "second"}
	request.ResolveSettings = func() (event.Settings, error) { return second, nil }
	if again, err := m.CreateProject(context.Background(), request, nil); err != nil || again != s {
		t.Fatalf("retry after defaults change: %v", err)
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	again, err := restarted.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	again.mu.Lock()
	got := again.state.Session.Settings
	again.mu.Unlock()
	if got != first {
		t.Fatalf("resolved settings changed: %+v", got)
	}
	request.Settings.Model = "explicit change"
	if _, err := restarted.CreateProject(context.Background(), request, nil); err == nil {
		t.Fatal("changed raw request accepted")
	}
}
