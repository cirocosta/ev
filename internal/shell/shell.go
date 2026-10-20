// Package shell runs commands as background process groups that a session
// owns. A command keeps running across turns until it exits, its owner
// stops it, or the manager closes.
package shell

import (
	"context"
	"errors"
	"fmt"
	"maps"
	"os"
	"os/exec"
	"slices"
	"strconv"
	"sync"
	"syscall"
	"time"
)

const (
	maxActive   = 8
	maxRetained = 32
	maxBuffered = 1 << 20
	stopGrace   = 2 * time.Second
	// drainWait bounds how long an observation of an exited process waits
	// for output still in the pipe.
	drainWait = 100 * time.Millisecond
)

// Observation is the output of a process since the previous observation.
// ExitCode is nil while the process runs. Truncated marks dropped output.
type Observation struct {
	ID        string `json:"id"`
	Running   bool   `json:"running"`
	ExitCode  *int   `json:"exit_code"`
	Output    string `json:"output"`
	Truncated bool   `json:"truncated,omitzero"`
	// Elapsed is how long the process ran, or has run so far; the model
	// does not see it.
	Elapsed time.Duration `json:"-"`
}

// Info describes a process for listings.
type Info struct {
	ID      string `json:"id"`
	Command string `json:"command"`
	Dir     string `json:"dir"`
	Running bool   `json:"running"`
	// Pid, Started, and ExitCode are for the server's machine report; the
	// model's listing leaves them out. Pid also names the process group.
	Pid      int       `json:"-"`
	Started  time.Time `json:"-"`
	ExitCode *int      `json:"-"`
}

// Manager owns started processes. Its methods are safe for concurrent use.
type Manager struct {
	env []string
	// Changed, when set, is called after a process starts or exits, so
	// that a listing of the processes can tell it is stale. It must only
	// take note and return. Set it before the first Run.
	Changed func()

	mu     sync.Mutex
	procs  map[string]*process
	order  []string
	next   int
	closed bool
}

// New returns a manager whose processes get env.
func New(env []string) *Manager {
	return &Manager{env: slices.Clone(env), procs: make(map[string]*process)}
}

type process struct {
	info Info
	pgid int
	done chan struct{}
	// drained is closed when all output was read: a background job that
	// keeps the pipe open can delay it past the exit.
	drained chan struct{}

	// exitCode and ended are set before done is closed.
	exitCode int
	ended    time.Time
	// exited is called after done is closed.
	exited func()

	mu        sync.Mutex
	output    []byte
	truncated bool
}

// Run starts command in dir with bash and observes it for up to yield.
func (m *Manager) Run(
	ctx context.Context,
	command, dir string,
	yield time.Duration,
) (Observation, error) {
	p, err := m.start(command, dir)
	if err != nil {
		return Observation{}, err
	}
	return p.observe(ctx, yield), nil
}

// Poll observes a process for up to yield, returning early when it exits.
func (m *Manager) Poll(ctx context.Context, id string, yield time.Duration) (Observation, error) {
	p, err := m.get(id)
	if err != nil {
		return Observation{}, err
	}
	return p.observe(ctx, yield), nil
}

// Stop ends a process group: SIGTERM, then SIGKILL after a grace period, or
// SIGKILL at once when force is set.
func (m *Manager) Stop(ctx context.Context, id string, force bool) (Observation, error) {
	p, err := m.get(id)
	if err != nil {
		return Observation{}, err
	}
	p.stop(force)
	return p.observe(ctx, 0), nil
}

// List describes the processes the manager retains.
func (m *Manager) List() []Info {
	m.mu.Lock()
	defer m.mu.Unlock()
	infos := make([]Info, 0, len(m.order))
	for _, id := range m.order {
		p := m.procs[id]
		info := p.info
		info.Running = p.running()
		if !info.Running {
			code := p.exitCode
			info.ExitCode = &code
		}
		infos = append(infos, info)
	}
	return infos
}

// Close stops every process group and refuses new commands.
func (m *Manager) Close() {
	m.mu.Lock()
	m.closed = true
	procs := slices.Collect(maps.Values(m.procs))
	m.mu.Unlock()
	var wg sync.WaitGroup
	for _, p := range procs {
		wg.Go(func() { p.stop(false) })
	}
	wg.Wait()
}

func (m *Manager) get(id string) (*process, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	p, ok := m.procs[id]
	if !ok {
		return nil, fmt.Errorf("no shell process %q; list shows the current ones", id)
	}
	return p, nil
}

func (m *Manager) start(command, dir string) (*process, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.closed {
		return nil, errors.New("shell manager is closed")
	}
	if err := m.makeRoom(); err != nil {
		return nil, err
	}
	m.next++
	id := "sh" + strconv.Itoa(m.next)
	p, err := spawn(id, command, dir, m.env, m.changed)
	if err != nil {
		return nil, err
	}
	m.procs[id] = p
	m.order = append(m.order, id)
	m.changed()
	return p, nil
}

// makeRoom enforces the active limit and forgets the oldest exited
// processes beyond the retained limit. Callers hold m.mu.
func (m *Manager) makeRoom() error {
	active := 0
	for _, p := range m.procs {
		if p.running() {
			active++
		}
	}
	if active >= maxActive {
		return fmt.Errorf("%d shell processes are running; stop one first", active)
	}
	for len(m.order) >= maxRetained {
		index := slices.IndexFunc(m.order, func(id string) bool { return !m.procs[id].running() })
		// unreachable while maxActive < maxRetained, since most retained
		// processes then have exited; kept so that a change there cannot panic.
		if index < 0 {
			break
		}
		delete(m.procs, m.order[index])
		m.order = slices.Delete(m.order, index, index+1)
	}
	return nil
}

// changed tells Changed, when set, that the processes changed.
func (m *Manager) changed() {
	if m.Changed != nil {
		m.Changed()
	}
}

func spawn(id, command, dir string, env []string, exited func()) (*process, error) {
	reader, writer, err := os.Pipe()
	if err != nil {
		return nil, err
	}
	cmd := exec.Command("bash", "-c", command)
	cmd.Dir, cmd.Env = dir, env
	cmd.Stdout, cmd.Stderr = writer, writer
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	err = cmd.Start()
	_ = writer.Close()
	if err != nil {
		_ = reader.Close()
		return nil, err
	}
	p := &process{
		info: Info{
			ID:      id,
			Command: command,
			Dir:     dir,
			Pid:     cmd.Process.Pid,
			Started: time.Now(),
		},
		pgid:    cmd.Process.Pid,
		done:    make(chan struct{}),
		drained: make(chan struct{}),
		exited:  exited,
	}
	go p.read(reader)
	go p.wait(cmd)
	return p, nil
}

func (p *process) read(reader *os.File) {
	defer close(p.drained)
	defer func() { _ = reader.Close() }()
	buffer := make([]byte, 32<<10)
	for {
		n, err := reader.Read(buffer)
		if n > 0 {
			p.append(buffer[:n])
		}
		if err != nil {
			return
		}
	}
}

func (p *process) append(data []byte) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.output = append(p.output, data...)
	if extra := len(p.output) - maxBuffered; extra > 0 {
		p.output = slices.Delete(p.output, 0, extra)
		p.truncated = true
	}
}

func (p *process) wait(cmd *exec.Cmd) {
	_ = cmd.Wait()
	p.exitCode = cmd.ProcessState.ExitCode()
	p.ended = time.Now()
	close(p.done)
	p.exited()
}

func (p *process) running() bool {
	select {
	case <-p.done:
		return false
	default:
		return true
	}
}

// observe waits up to yield for the process to exit, then returns the
// output since the previous observation. Output alone does not end the
// wait early, so a chatty process is observed in batches.
func (p *process) observe(ctx context.Context, yield time.Duration) Observation {
	timer := time.NewTimer(yield)
	defer timer.Stop()
	select {
	case <-p.done:
	case <-timer.C:
	case <-ctx.Done():
	}
	observation := Observation{ID: p.info.ID, Running: p.running()}
	observation.Elapsed = time.Since(p.info.Started)
	if !observation.Running {
		p.drain()
		code := p.exitCode
		observation.ExitCode = &code
		observation.Elapsed = p.ended.Sub(p.info.Started)
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	observation.Output, observation.Truncated = string(p.output), p.truncated
	p.output, p.truncated = nil, false
	return observation
}

// drain waits briefly for the output of an exited process.
func (p *process) drain() {
	select {
	case <-p.drained:
	case <-time.After(drainWait):
	}
}

func (p *process) stop(force bool) {
	if !force {
		_ = syscall.Kill(-p.pgid, syscall.SIGTERM)
		select {
		case <-p.done:
		case <-time.After(stopGrace):
		}
	}
	// the group can outlive its leader, for example a background job.
	_ = syscall.Kill(-p.pgid, syscall.SIGKILL)
	<-p.done
}

// ReserveID prevents a historical process handle from naming a new process.
func (m *Manager) ReserveID(id string) {
	if len(id) < 3 || id[:2] != "sh" {
		return
	}
	n, err := strconv.Atoi(id[2:])
	if err != nil || n < 0 {
		return
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if n > m.next {
		m.next = n
	}
}
