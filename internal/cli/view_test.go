package cli

import (
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/client"
)

func TestFindViewer(t *testing.T) {
	dir := t.TempDir()
	exe := filepath.Join(dir, "ev")
	beside := filepath.Join(dir, viewerName)
	notFound := func(string) (string, error) { return "", errors.New("not found") }
	onPath := func(string) (string, error) { return "/opt/bin/ev-view", nil }

	if _, err := findViewer(exe, notFound); !errors.Is(err, errNoViewer) {
		t.Fatalf("missing viewer: %v", err)
	}
	if got, err := findViewer(exe, onPath); err != nil || got != "/opt/bin/ev-view" {
		t.Fatalf("on PATH: %q, %v", got, err)
	}
	// a file that cannot run is not the viewer.
	if err := os.WriteFile(beside, []byte("#!/bin/sh\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if got, _ := findViewer(exe, onPath); got != "/opt/bin/ev-view" {
		t.Fatalf("not executable: %q", got)
	}
	if err := os.Chmod(beside, 0o755); err != nil {
		t.Fatal(err)
	}
	if got, err := findViewer(exe, onPath); err != nil || got != beside {
		t.Fatalf("beside ev: %q, %v", got, err)
	}
}

func TestOpensWindow(t *testing.T) {
	for args, want := range map[string]bool{
		"":              true,
		"open 3f2a":     true,
		".":             true,
		"./open":        true,
		"settings":      true,
		"sessions":      false,
		"dump --live x": false,
	} {
		if got := opensWindow(strings.Fields(args)); got != want {
			t.Errorf("%q: got %v", args, got)
		}
	}
}

func TestViewExec(t *testing.T) {
	if testing.Short() {
		t.Skip("builds the CLI and starts a private server")
	}
	// a short path keeps the unix socket below macOS's limit.
	dir, err := os.MkdirTemp("/tmp", "ev-view-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	bin := filepath.Join(dir, "App with spaces")
	if err := os.MkdirAll(bin, 0o700); err != nil {
		t.Fatal(err)
	}
	exe := filepath.Join(bin, "ev")
	build := exec.Command("go", "build", "-o", exe, "../../cmd/ev")
	if out, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build CLI: %v\n%s", err, out)
	}
	home := filepath.Join(dir, "home")
	if err := os.Mkdir(home, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(home, "settings.json"),
		[]byte(`{"tailscale":false}`),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	env := append(os.Environ(), "EV_STATE="+filepath.Join(dir, "state"), "EV_HOME="+home,
		"PATH=/usr/bin:/bin", "EV_VIEW_PROBE=preserved")
	t.Cleanup(func() {
		stop := exec.Command(exe, "stop")
		stop.Env = env
		if out, err := stop.CombinedOutput(); err != nil {
			t.Errorf("stop private server: %v\n%s", err, out)
		}
	})
	// a copy is another build: the app launch must keep its server.
	other := filepath.Join(dir, "ev-other")
	data, err := os.ReadFile(exe)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(other, data, 0o755); err != nil {
		t.Fatal(err)
	}
	start := exec.Command(other, "sessions")
	start.Env = env
	if out, err := start.CombinedOutput(); err != nil {
		t.Fatalf("start a server of another build: %v\n%s", err, out)
	}
	socket := client.Socket(filepath.Join(dir, "state", "ev.sock"), "test")
	before, err := socket.Info(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	viewer := filepath.Join(bin, viewerName)
	script := "#!/bin/sh\nprintf '%s\\n' \"$$\" \"$EV_VIEW_PROBE\" \"$@\"\n"
	if err := os.WriteFile(viewer, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{{"settings"}, {"open", "session with spaces", "--exec"}} {
		t.Run(strings.Join(args, "/"), func(t *testing.T) {
			cmd := exec.Command(exe, append([]string{"view", "--exec"}, args...)...)
			cmd.Env = env
			var out strings.Builder
			cmd.Stdout, cmd.Stderr = &out, &out
			if err := cmd.Start(); err != nil {
				t.Fatal(err)
			}
			if err := cmd.Wait(); err != nil {
				t.Fatalf("launch: %v\n%s", err, out.String())
			}
			want := strings.Join(
				append([]string{strconv.Itoa(cmd.Process.Pid), "preserved"}, args...),
				"\n",
			) + "\n"
			if out.String() != want {
				t.Fatalf(
					"exec must preserve PID, environment, and arguments:\ngot  %q\nwant %q",
					out.String(),
					want,
				)
			}
		})
	}
	after, err := socket.Info(t.Context())
	if err != nil || after.Build != before.Build {
		t.Fatalf("the app launch replaced a compatible server: %v, %q, want %q",
			err, after.Build, before.Build)
	}
	cmd := exec.Command(exe, "view", "sessions")
	cmd.Env = env
	out, err := cmd.CombinedOutput()
	if err != nil || !strings.HasSuffix(string(out), "preserved\nsessions\n") {
		t.Fatalf("ordinary foreground viewer: %v, %q", err, out)
	}
	if err := os.Remove(viewer); err != nil {
		t.Fatal(err)
	}
	cmd = exec.Command(exe, "view", "--exec")
	cmd.Env = env
	out, err = cmd.CombinedOutput()
	if err == nil || !strings.Contains(string(out), "ev-view is not installed") {
		t.Fatalf("missing viewer: %v, %q", err, out)
	}
}
