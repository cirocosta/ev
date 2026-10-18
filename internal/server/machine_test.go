package server

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/shell"
)

func TestParseStatus(t *testing.T) {
	out := `# branch.oid 1d90b42aa
# branch.head machine-introspect
# branch.upstream origin/machine-introspect
# branch.ab +2 -1
1 .M N... 100644 100644 100644 aaa bbb internal/server/server.go
2 R. N... 100644 100644 100644 aaa bbb R100 new.go	old.go
u UU N... 100644 100644 100644 100644 a b c conflict.go
? notes.txt
`
	git, err := parseStatus([]byte(out))
	if err != nil {
		t.Fatal(err)
	}
	want := Git{
		Branch: "machine-introspect", Upstream: "origin/machine-introspect",
		Ahead: 2, Behind: 1, Dirty: 4,
	}
	if *git != want {
		t.Fatalf("git = %+v", *git)
	}
	fresh, err := parseStatus([]byte("# branch.oid (initial)\n# branch.head (detached)\n"))
	if err != nil || *fresh != (Git{Branch: "(detached)"}) {
		t.Fatalf("fresh = %+v, %v", fresh, err)
	}
	if _, err := parseStatus([]byte("# branch.ab two -1\n")); err == nil {
		t.Fatal("bad branch.ab parsed")
	}
}

func TestGitErrorKeepsTheReason(t *testing.T) {
	stderr := "fatal: not a git repository (or any of the parent directories): .git\n"
	if got := gitError(stderr, nil).Error(); got != "not a git repository" {
		t.Fatalf("error = %q", got)
	}
}

func TestParseCPUTime(t *testing.T) {
	for s, want := range map[string]time.Duration{
		"0:00.03":     30 * time.Millisecond,
		"75:01.50":    75*time.Minute + 1500*time.Millisecond,
		"01:02:03":    time.Hour + 2*time.Minute + 3*time.Second,
		"2-00:00:01":  48*time.Hour + time.Second,
		"1:02:03.25":  time.Hour + 2*time.Minute + 3250*time.Millisecond,
		"00:00:00.00": 0,
	} {
		got, err := parseCPUTime(s)
		if err != nil || got != want {
			t.Errorf("parseCPUTime(%q) = %v, %v; want %v", s, got, err, want)
		}
	}
	for _, s := range []string{"", "12", "a:01", "x-00:00:01", "1:2:3:4"} {
		if _, err := parseCPUTime(s); err == nil {
			t.Errorf("parseCPUTime(%q) succeeded", s)
		}
	}
}

func TestParsePS(t *testing.T) {
	out := `    1     1  13472   2:01.44
  512   512   1088   0:00.01
  513   512   2048   0:01.00
 garbage line
`
	procs := parsePS([]byte(out))
	if len(procs) != 3 {
		t.Fatalf("procs = %+v", procs)
	}
	groups := byGroup(procs)
	if g := groups[512]; g.processes != 2 || g.rss != (1088+2048)*1024 ||
		g.cpu != 1010*time.Millisecond {
		t.Fatalf("group 512 = %+v", g)
	}
}

func TestParseProcStat(t *testing.T) {
	// a command name with spaces and a parenthesis, as /proc allows.
	stat := "4242 (sleep (x) 1) S 4200 4200 4200 0 -1 4194304 90 0 0 0 " +
		"150 50 0 0 20 0 1 0 12345 2265088 320 18446744073709551615 0 0 0\n"
	p, err := parseProcStat([]byte(stat), 10*time.Millisecond, 4096)
	if err != nil {
		t.Fatal(err)
	}
	if p.pgid != 4200 || p.cpu != 2*time.Second || p.rss != 320*4096 {
		t.Fatalf("proc = %+v", p)
	}
	if _, err := parseProcStat([]byte("4242 (sleep) S 1 2"), time.Millisecond, 1); err == nil {
		t.Fatal("short stat parsed")
	}
}

func TestSessionShellsJoinsGroups(t *testing.T) {
	code := 0
	infos := []session.Info{
		{ID: "a", Cwd: "/w", Status: session.StatusRunning},
		{ID: "b", Cwd: "/w", Status: session.StatusIdle},
	}
	shells := map[string][]shell.Info{"a": {
		{ID: "sh1", Command: strings.Repeat("x", maxCommand+10), Pid: 7, Running: true},
		{ID: "sh2", Command: "true", Pid: 9, ExitCode: &code},
	}}
	groups := map[int]usage{7: {processes: 2, cpu: 1500 * time.Millisecond, rss: 1 << 20}}
	got := sessionShells(infos, shells, groups)
	if len(got) != 1 || got[0].ID != "a" || len(got[0].Shells) != 2 {
		t.Fatalf("sessions = %+v", got)
	}
	sh1, sh2 := got[0].Shells[0], got[0].Shells[1]
	if sh1.Processes != 2 || sh1.CPUMillis != 1500 || sh1.RSS != 1<<20 ||
		len(sh1.Command) != maxCommand+3 {
		t.Fatalf("sh1 = %+v", sh1)
	}
	if sh2.Running || sh2.ExitCode == nil || sh2.Processes != 0 {
		t.Fatalf("sh2 = %+v", sh2)
	}
}

func TestTruncateKeepsCharacters(t *testing.T) {
	if got := truncate("héllo", 2); got != "h..." {
		t.Fatalf("truncate = %q", got)
	}
	if got := truncate("short", 10); got != "short" {
		t.Fatalf("truncate = %q", got)
	}
}

func TestProjectsGroupByDirectory(t *testing.T) {
	var infos []session.Info
	for i := range maxProjects + 2 {
		infos = append(infos, session.Info{Cwd: "/p" + string(rune('a'+i))})
	}
	infos = append(infos, session.Info{Cwd: "/pa", Status: session.StatusApproval})
	got := projects(infos)
	if len(got) != maxProjects || got[0].Dir != "/pa" || got[0].Sessions != 2 ||
		got[0].Running != 1 {
		t.Fatalf("projects = %+v", got)
	}
	if projects(nil) == nil {
		t.Fatal("no projects encode as null")
	}
}

// TestMachineReportsProjects asks git about a session's directory.
func TestMachineReportsProjects(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("no git")
	}
	repo := t.TempDir()
	git := exec.Command("git", "-C", repo, "init", "-q", "-b", "work")
	if out, err := git.CombinedOutput(); err != nil {
		t.Fatalf("git init: %v %s", err, out)
	}
	if err := os.WriteFile(filepath.Join(repo, "a.txt"), []byte("a"), 0o600); err != nil {
		t.Fatal(err)
	}
	manager, _ := newManager(t)
	h := Handler(Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
	}, true, "")
	id := strings.Repeat("a", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id, Cwd: repo}); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, httptest.NewRequest(http.MethodGet, "/v1/machine", nil))
	var report MachineReport
	if err := json.NewDecoder(w.Body).Decode(&report); err != nil || w.Code != http.StatusOK {
		t.Fatalf("machine = %d, %v", w.Code, err)
	}
	if len(report.Projects) != 1 || len(report.Sessions) != 0 {
		t.Fatalf("report = %+v", report)
	}
	p := report.Projects[0]
	if p.Dir != repo || p.Sessions != 1 || p.Git == nil ||
		*p.Git != (Git{Branch: "work", Dirty: 1}) {
		t.Fatalf("project = %+v git = %+v", p, p.Git)
	}
}

func TestReadProcsFindsThisProcess(t *testing.T) {
	procs, err := readProcs(t.Context())
	if err != nil {
		t.Skip(err)
	}
	if byGroup(procs)[syscall.Getpgrp()].processes == 0 {
		t.Fatalf("own group missing from %d processes", len(procs))
	}
}
