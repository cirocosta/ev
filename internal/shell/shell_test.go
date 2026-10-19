package shell

import (
	"os"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestRunObservesOutputAndExit(t *testing.T) {
	m := New(os.Environ())
	t.Cleanup(m.Close)
	got, err := m.Run(t.Context(), "echo hi; echo err >&2; exit 3", t.TempDir(), 5*time.Second)
	if err != nil {
		t.Fatal(err)
	}
	if got.Running || got.ExitCode == nil || *got.ExitCode != 3 {
		t.Fatalf("observation = %+v", got)
	}
	if got.Output != "hi\nerr\n" {
		t.Fatalf("output = %q", got.Output)
	}
}

func TestPollReturnsOnlyNewOutput(t *testing.T) {
	m := New(os.Environ())
	t.Cleanup(m.Close)
	first, err := m.Run(
		t.Context(),
		"echo one; sleep 0.3; echo two; sleep 60",
		"",
		150*time.Millisecond,
	)
	if err != nil {
		t.Fatal(err)
	}
	if !first.Running || first.Output != "one\n" {
		t.Fatalf("first = %+v", first)
	}
	second, err := m.Poll(t.Context(), first.ID, 500*time.Millisecond)
	if err != nil {
		t.Fatal(err)
	}
	if !second.Running || second.Output != "two\n" {
		t.Fatalf("second = %+v", second)
	}
}

func TestStopEndsTheWholeGroup(t *testing.T) {
	m := New(os.Environ())
	t.Cleanup(m.Close)
	dir := t.TempDir()
	started, err := m.Run(t.Context(), "sleep 60 & echo $!; wait", dir, 200*time.Millisecond)
	if err != nil {
		t.Fatal(err)
	}
	pid := strings.TrimSpace(started.Output)
	stopped, err := m.Stop(t.Context(), started.ID, false)
	if err != nil {
		t.Fatal(err)
	}
	if stopped.Running {
		t.Fatalf("stopped = %+v", stopped)
	}
	child, err := strconv.Atoi(pid)
	if err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(2 * time.Second)
	for syscall.Kill(child, 0) == nil {
		if time.Now().After(deadline) {
			t.Fatalf("background child %d survived stop", child)
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func TestActiveLimit(t *testing.T) {
	m := New(os.Environ())
	t.Cleanup(m.Close)
	for range maxActive {
		if _, err := m.Run(t.Context(), "sleep 60", "", 0); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := m.Run(t.Context(), "true", "", 0); err == nil {
		t.Fatal("ran past the active limit")
	}
	if got := len(m.List()); got != maxActive {
		t.Fatalf("list = %d", got)
	}
}

func TestUnknownProcess(t *testing.T) {
	m := New(nil)
	if _, err := m.Poll(t.Context(), "sh9", 0); err == nil {
		t.Fatal("polled an unknown process")
	}
}

func TestListReportsPidAndExit(t *testing.T) {
	m := New(os.Environ())
	t.Cleanup(m.Close)
	before := time.Now()
	if _, err := m.Run(t.Context(), "exit 4", "", 5*time.Second); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Run(t.Context(), "sleep 60", "", 0); err != nil {
		t.Fatal(err)
	}
	list := m.List()
	done, live := list[0], list[1]
	if done.Running || done.ExitCode == nil || *done.ExitCode != 4 {
		t.Fatalf("done = %+v", done)
	}
	if !live.Running || live.ExitCode != nil || live.Pid <= 0 || live.Started.Before(before) {
		t.Fatalf("live = %+v", live)
	}
	if pgid, err := syscall.Getpgid(live.Pid); err != nil || pgid != live.Pid {
		t.Fatalf("pgid = %d, %v", pgid, err)
	}
}

func TestBackgroundGroupOutlivesLeader(t *testing.T) {
	for _, finish := range []string{"exit", "stop", "close"} {
		t.Run(finish, func(t *testing.T) {
			m := New(os.Environ())
			t.Cleanup(m.Close)
			got, err := m.Run(
				t.Context(),
				"(sleep 1; printf background > note) >/dev/null 2>&1 & exit 7",
				t.TempDir(),
				200*time.Millisecond,
			)
			if err != nil {
				t.Fatal(err)
			}
			if !got.Running {
				t.Fatalf("group reported exited with live background child: %+v", got)
			}
			switch finish {
			case "stop":
				got, err = m.Stop(t.Context(), got.ID, true)
			case "close":
				m.Close()
				got, err = m.Poll(t.Context(), got.ID, 0)
			default:
				got, err = m.Poll(t.Context(), got.ID, 5*time.Second)
			}
			if err != nil || got.Running || got.ExitCode == nil || *got.ExitCode != 7 {
				t.Fatalf("group did not finish: %+v, %v", got, err)
			}
		})
	}
}

func TestLiveGroupIgnoresZombies(t *testing.T) {
	if liveGroup(" 42 Z\n 42 Z+\n 99 S\n", "42") {
		t.Fatal("zombies kept group busy")
	}
	if !liveGroup(" 42 Z\n 42 S+\n", "42") {
		t.Fatal("live member ignored")
	}
}
