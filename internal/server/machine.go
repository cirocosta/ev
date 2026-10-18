package server

import (
	"context"
	"os"
	"slices"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/shell"
)

const (
	// machineFor is how long a machine report is reused: it runs ps and
	// git, and a viewer polls it every few seconds.
	machineFor = 2 * time.Second
	// reportTimeout bounds each command a report runs.
	reportTimeout = 2 * time.Second
	// maxProjects bounds the git commands of one report: the most
	// recently updated directories win.
	maxProjects = 16
	// maxCommand bounds a reported command line.
	maxCommand = 200
)

// MachineReport is what runs under ev on a server's machine: the shell
// processes of its loaded sessions and the state of its project
// directories. It is read-only.
type MachineReport struct {
	Time     time.Time       `json:"time"`
	Sessions []SessionShells `json:"sessions"`
	Projects []Project       `json:"projects"`
}

// SessionShells is a loaded session with the shell processes it retains.
type SessionShells struct {
	ID     string  `json:"id"`
	Title  string  `json:"title,omitzero"`
	Cwd    string  `json:"cwd"`
	Status string  `json:"status"`
	Shells []Shell `json:"shells"`
}

// Shell is one background command. Processes counts the live processes
// of its group, which can outlive the command itself; CPU and RSS add
// them up.
type Shell struct {
	ID        string    `json:"id"`
	Command   string    `json:"command"`
	Pid       int       `json:"pid"`
	Running   bool      `json:"running"`
	ExitCode  *int      `json:"exit_code,omitzero"`
	Started   time.Time `json:"started"`
	Processes int       `json:"processes"`
	CPUMillis int64     `json:"cpu_ms"`
	RSS       uint64    `json:"rss"`
}

// Project is a directory that sessions on this server work in.
type Project struct {
	Dir      string `json:"dir"`
	Sessions int    `json:"sessions"`
	Running  int    `json:"running,omitzero"`
	Git      *Git   `json:"git,omitzero"`
	// Error says why git could not describe the directory.
	Error string `json:"error,omitzero"`
}

// Git is the state of a work tree, from git status.
type Git struct {
	Branch   string `json:"branch"`
	Upstream string `json:"upstream,omitzero"`
	Ahead    int    `json:"ahead,omitzero"`
	Behind   int    `json:"behind,omitzero"`
	// Dirty counts changed, unmerged, and untracked paths.
	Dirty int `json:"dirty"`
}

// usage is what the operating system reports for one process group.
type usage struct {
	processes int
	cpu       time.Duration
	rss       uint64
}

// proc is one process of the operating system's table.
type proc struct {
	pgid int
	cpu  time.Duration
	rss  uint64
}

// machineCache reuses a report for machineFor; concurrent requests wait
// for one report instead of each running the commands.
type machineCache struct {
	mu   sync.Mutex
	at   time.Time
	last *MachineReport
}

func (c *machineCache) get(ctx context.Context, sessions *session.Manager) (*MachineReport, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.last != nil && time.Since(c.at) < machineFor {
		return c.last, nil
	}
	report, err := buildReport(ctx, sessions)
	if err != nil {
		return nil, err
	}
	c.last, c.at = report, time.Now()
	return report, nil
}

func buildReport(ctx context.Context, sessions *session.Manager) (*MachineReport, error) {
	infos, err := sessions.List()
	if err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(ctx, reportTimeout)
	defer cancel()
	shells := sessions.LoadedShells()
	var groups map[int]usage
	if len(shells) > 0 {
		// a process table that cannot be read leaves the usage zero.
		procs, _ := readProcs(ctx)
		groups = byGroup(procs)
	}
	return &MachineReport{
		Time:     time.Now(),
		Sessions: sessionShells(infos, shells, groups),
		Projects: describeProjects(ctx, projects(infos)),
	}, nil
}

// sessionShells joins the listed sessions with their shells and the
// usage of each shell's process group, most recently updated first.
func sessionShells(
	infos []session.Info,
	shells map[string][]shell.Info,
	groups map[int]usage,
) []SessionShells {
	out := []SessionShells{}
	for _, info := range infos {
		list, ok := shells[info.ID]
		if !ok {
			continue
		}
		s := SessionShells{
			ID: info.ID, Title: info.Title, Cwd: info.Cwd, Status: info.Status,
			Shells: make([]Shell, 0, len(list)),
		}
		for _, p := range list {
			s.Shells = append(s.Shells, newShell(p, groups[p.Pid]))
		}
		out = append(out, s)
	}
	return out
}

func newShell(p shell.Info, u usage) Shell {
	return Shell{
		ID:        p.ID,
		Command:   truncate(p.Command, maxCommand),
		Pid:       p.Pid,
		Running:   p.Running,
		ExitCode:  p.ExitCode,
		Started:   p.Started,
		Processes: u.processes,
		CPUMillis: u.cpu.Milliseconds(),
		RSS:       u.rss,
	}
}

// truncate shortens s to at most n bytes without splitting a character.
func truncate(s string, n int) string {
	if len(s) <= n {
		return s
	}
	for n > 0 && !isRuneStart(s[n]) {
		n--
	}
	return s[:n] + "..."
}

func isRuneStart(b byte) bool { return b&0xc0 != 0x80 }

// byGroup adds up the processes of each process group.
func byGroup(procs []proc) map[int]usage {
	groups := make(map[int]usage)
	for _, p := range procs {
		u := groups[p.pgid]
		u.processes++
		u.cpu += p.cpu
		u.rss += p.rss
		groups[p.pgid] = u
	}
	return groups
}

// projects groups sessions by directory, most recently updated first, and
// keeps the first maxProjects. infos are sorted by update already.
func projects(infos []session.Info) []Project {
	out := []Project{}
	for _, info := range infos {
		p := projectOf(&out, info.Cwd)
		if p == nil {
			continue
		}
		p.Sessions++
		if info.Status == session.StatusRunning || info.Status == session.StatusApproval {
			p.Running++
		}
	}
	return out
}

// projectOf finds the project of dir, adding it while there is room.
func projectOf(projects *[]Project, dir string) *Project {
	index := slices.IndexFunc(*projects, func(p Project) bool { return p.Dir == dir })
	if index >= 0 {
		return &(*projects)[index]
	}
	if len(*projects) == maxProjects {
		return nil
	}
	*projects = append(*projects, Project{Dir: dir})
	return &(*projects)[len(*projects)-1]
}

// describeProjects asks git about every project at once.
func describeProjects(ctx context.Context, projects []Project) []Project {
	env := append(os.Environ(), "GIT_OPTIONAL_LOCKS=0")
	var wg sync.WaitGroup
	for i := range projects {
		wg.Go(func() {
			git, err := gitStatus(ctx, projects[i].Dir, env)
			if err != nil {
				projects[i].Error = err.Error()
				return
			}
			projects[i].Git = git
		})
	}
	wg.Wait()
	return projects
}
