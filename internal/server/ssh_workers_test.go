package server

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestSSHOnlyMachines(t *testing.T) {
	h := Handler(
		Config{
			Workers: func() []Machine { return []Machine{{Name: "ssh:mini", Unix: "/tmp/private/s"}} },
		},
		true,
		"",
	)
	w := httptest.NewRecorder()
	h.ServeHTTP(w, httptest.NewRequest(http.MethodGet, "/v1/machines", nil))
	if w.Code != http.StatusOK {
		t.Fatalf("status %d: %s", w.Code, w.Body.String())
	}
	var got []Machine
	if err := json.Unmarshal(
		w.Body.Bytes(),
		&got,
	); err != nil || len(got) != 2 ||
		got[1].Unix == "" {
		t.Fatalf("machines: %s (%v)", w.Body.String(), err)
	}
}

func TestSSHNames(t *testing.T) {
	m := Machine{Name: "ssh:mini"}
	if m.Named("mini") || m.Named("") || !m.Named("ssh:mini") {
		t.Fatal("SSH names must be qualified and nonempty")
	}
}

func TestSSHWorkerSettings(t *testing.T) {
	path := filepath.Join(t.TempDir(), "settings.json")
	if workers, err := readSSHWorkers(path); err != nil || len(workers) != 0 {
		t.Fatalf("missing: %v %v", workers, err)
	}
	cases := []struct {
		name, data string
		valid      bool
	}{
		{"missing", `{}`, true},
		{"empty", `{"ssh_workers":[]}`, true},
		{"null", `{"ssh_workers":null}`, false},
		{"root null", `null`, false},
		{"malformed", `{"ssh_workers":`, false},
		{"valid", `{"ssh_workers":[{"name":"mini","host":"mini","socket":"/tmp/ev.sock"}]}`, true},
		{
			"duplicate",
			`{"ssh_workers":[{"name":"mini","host":"mini","socket":"/s"},{"name":"mini","host":"other","socket":"/s"}]}`,
			false,
		},
		{"uppercase", `{"ssh_workers":[{"name":"Mini","host":"mini","socket":"/s"}]}`, false},
		{"reserved", `{"ssh_workers":[{"name":"local","host":"mini","socket":"/s"}]}`, false},
		{
			"option",
			`{"ssh_workers":[{"name":"mini","host":"-oProxyCommand=evil","socket":"/s"}]}`,
			false,
		},
		{
			"whitespace",
			`{"ssh_workers":[{"name":"mini","host":"mini other","socket":"/s"}]}`,
			false,
		},
		{"relative", `{"ssh_workers":[{"name":"mini","host":"mini","socket":"~/s"}]}`, false},
		{
			"forward injection",
			`{"ssh_workers":[{"name":"mini","host":"mini","socket":"/s:host:22"}]}`,
			false,
		},
		{
			"config relative",
			`{"ssh_workers":[{"name":"mini","host":"mini","config":"relative","socket":"/s"}]}`,
			false,
		},
	}
	cases = append(cases, struct {
		name, data string
		valid      bool
	}{"config null", `{"ssh_workers":[{"name":"mini","host":"mini","config":null,"socket":"/s"}]}`, false})
	for _, tt := range cases {
		t.Run(tt.name, func(t *testing.T) {
			if err := os.WriteFile(path, []byte(tt.data), 0o600); err != nil {
				t.Fatal(err)
			}
			_, err := readSSHWorkers(path)
			if (err == nil) != tt.valid {
				t.Fatalf("valid=%v err=%v", tt.valid, err)
			}
		})
	}
}

func TestSSHCombinedAndTrustedDiscovery(t *testing.T) {
	for _, tt := range []struct {
		name    string
		peers   Tailnet
		trusted bool
		status  int
	}{
		{"combined", &fakeTailnet{}, true, http.StatusOK},
		{"tailnet unavailable", noTailnet{}, true, http.StatusOK},
		{"untrusted", nil, false, http.StatusForbidden},
	} {
		t.Run(tt.name, func(t *testing.T) {
			h := Handler(
				Config{
					Tailnet: tt.peers,
					Workers: func() []Machine { return []Machine{{Name: "ssh:mini", Unix: "/private/s"}} },
				},
				tt.trusted,
				"token",
			)
			w := httptest.NewRecorder()
			r := httptest.NewRequest(http.MethodGet, "/v1/machines", nil)
			r.Header.Set("Authorization", "Bearer token")
			h.ServeHTTP(w, r)
			if w.Code != tt.status {
				t.Fatalf("%d %s", w.Code, w.Body.String())
			}
			if !tt.trusted && strings.Contains(w.Body.String(), "/private/s") {
				t.Fatal("untrusted endpoint leak")
			}
			if tt.trusted && !strings.Contains(w.Body.String(), `"name":"ssh:mini"`) {
				t.Fatal(w.Body.String())
			}
		})
	}
}

func TestSSHMasterForwardingOptions(t *testing.T) {
	if _, err := exec.LookPath("ssh"); err != nil {
		t.Skip(err)
	}
	dir := t.TempDir()
	config := filepath.Join(dir, "original")
	data := `Host mini
 HostName 127.0.0.1
 Port 2222
 LocalForward /tmp/inherited-local /tmp/remote
 RemoteForward /tmp/inherited-remote /tmp/local
 DynamicForward 127.0.0.1:29999
 ClearAllForwardings no
 IdentityFile "/tmp/key with spaces"
 UserKnownHostsFile "/tmp/hosts with spaces"
 ProxyCommand /bin/echo proxy
`
	if err := os.WriteFile(config, []byte(data), 0o600); err != nil {
		t.Fatal(err)
	}
	args := append(
		[]string{"-G"},
		masterArgs(SSHWorker{Host: "mini", Config: config}, filepath.Join(dir, "c"))...)
	out, err := sshCommand(t.Context(), args...).Output()
	if err != nil {
		t.Fatal(err)
	}
	effective := string(out)
	if strings.Contains(effective, "inherited") || strings.Contains(effective, "29999") {
		t.Fatalf("inherited forwarding: %s", out)
	}
	for _, required := range []string{"clearallforwardings yes", "batchmode yes", "stricthostkeychecking true", "forwardagent no", "forwardx11 no", "permitlocalcommand no", "controlmaster true", "controlpersist no", "streamlocalbindmask 0177", "sessiontype none", "identityfile /tmp/key with spaces", "userknownhostsfile /tmp/hosts with spaces", "proxycommand /bin/echo proxy"} {
		if !strings.Contains(effective, required) {
			t.Fatalf("missing %q: %s", required, out)
		}
	}
}

func TestSSHManagerReloadAndShutdown(t *testing.T) {
	if _, err := exec.LookPath("ssh"); err != nil {
		t.Skip(err)
	}
	dir := t.TempDir()
	config := filepath.Join(dir, "ssh_config")
	path := filepath.Join(dir, "settings.json")
	if err := os.WriteFile(
		config,
		[]byte("Host mini\n HostName 127.0.0.1\n Port 1\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	worker := SSHWorker{Name: "mini", Host: "mini", Config: config, Socket: "/s"}
	write := func(value any) {
		t.Helper()
		data, err := json.Marshal(value)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, data, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	write(map[string]any{"ssh_workers": []SSHWorker{worker}})
	reports := make(chan error, 10)
	manager := &sshWorkers{machines: make(map[string]Machine), report: func(err error) {
		select {
		case reports <- err:
		default:
		}
	}}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan struct{})
	go func() { defer close(done); manager.run(ctx, path) }()
	waitSSH(t, func() bool { return len(manager.snapshot()) == 1 })
	write(map[string]any{"ssh_workers": nil})
	select {
	case err := <-reports:
		if err == nil {
			t.Fatal("empty diagnostic")
		}
	case <-time.After(3 * time.Second):
		t.Fatal("no diagnostic")
	}
	time.Sleep(1100 * time.Millisecond)
	if len(manager.snapshot()) != 1 {
		t.Fatal("invalid reload discarded last good")
	}
	worker.Socket = "/changed"
	write(map[string]any{"ssh_workers": []SSHWorker{worker}})
	time.Sleep(1100 * time.Millisecond)
	if len(manager.snapshot()) != 1 {
		t.Fatal("changed worker missing")
	}
	write(map[string]any{"ssh_workers": []SSHWorker{}})
	waitSSH(t, func() bool { return len(manager.snapshot()) == 0 })
	cancel()
	select {
	case <-done:
	case <-time.After(3 * time.Second):
		t.Fatal("shutdown blocked")
	}
}

func waitSSH(t *testing.T, condition func() bool) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		if condition() {
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatal("timed out waiting for SSH worker")
}

func TestSSHLiveTunnel(t *testing.T) {
	config := os.Getenv("EV_SSH_TEST_CONFIG")
	if config == "" {
		t.Skip("set EV_SSH_TEST_CONFIG to an isolated local sshd configuration")
	}
	dir, err := os.MkdirTemp("/tmp", "ev-ssh-test-")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = os.RemoveAll(dir) }()
	path := filepath.Join(dir, "remote")
	listener, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	remote := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_ = json.NewEncoder(w).Encode(Info{API: API, Build: "ssh-live"})
	}), ReadHeaderTimeout: time.Second}
	go func() { _ = remote.Serve(listener) }()
	defer func() { _ = remote.Close() }()
	manager := &sshWorkers{machines: make(map[string]Machine)}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan struct{})
	worker := SSHWorker{Name: "mini", Host: "mini", Config: config, Socket: path}
	go func() {
		defer close(done)
		manager.worker(ctx, worker)
	}()
	waitSSH(t, func() bool {
		select {
		case <-done:
			t.Fatal("worker exited")
		default:
		}
		m := manager.snapshot()
		return len(m) == 1 && m[0].Unix != ""
	})
	socket := manager.snapshot()[0].Unix
	if mode, err := os.Stat(filepath.Dir(socket)); err != nil || mode.Mode().Perm() != 0o700 {
		t.Fatalf("directory not private: %v %v", mode, err)
	}
	// retain the same dial target, as a CLI follow client does.
	transport := &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			var d net.Dialer
			return d.DialContext(ctx, "unix", socket)
		},
		DisableKeepAlives: true,
	}
	defer transport.CloseIdleConnections()
	client := &http.Client{Transport: transport, Timeout: time.Second}
	control := filepath.Join(filepath.Dir(socket), "c")
	if out, err := sshCommand(
		t.Context(),
		"-F",
		"/dev/null",
		"-S",
		control,
		"-O",
		"exit",
		"mini",
	).CombinedOutput(); err != nil {
		t.Fatalf("stop master: %v: %s", err, out)
	}
	waitSSH(t, func() bool { return !manager.snapshot()[0].Online })
	waitSSH(t, func() bool { return manager.snapshot()[0].Online })
	response, err := client.Get("http://ev/v1/info")
	if err != nil {
		t.Fatalf(
			"retained client cannot recover: %v (new endpoint %s)",
			err,
			manager.snapshot()[0].Unix,
		)
	}
	_ = response.Body.Close()
	if manager.snapshot()[0].Unix != socket {
		t.Fatal("worker endpoint changed across master retry")
	}
	cancel()
	select {
	case <-done:
	case <-time.After(3 * time.Second):
		t.Fatal("tunnel shutdown blocked")
	}
	if _, err := os.Stat(filepath.Dir(socket)); !os.IsNotExist(err) {
		t.Fatalf("tunnel directory remains: %v", err)
	}
}

func TestSSHProxyCommandCancellation(t *testing.T) {
	if _, err := exec.LookPath("ssh"); err != nil {
		t.Skip(err)
	}
	pidfile := filepath.Join(t.TempDir(), "proxy.pid")
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	proxy := fmt.Sprintf("sh -c 'echo $$ > %s; exec sleep 60'", pidfile)
	cmd := sshCommand(
		ctx,
		"-F",
		"/dev/null",
		"-o",
		"ProxyCommand="+proxy,
		"-o",
		"BatchMode=yes",
		"-N",
		"unused",
	)
	capture := &limitedCapture{limit: 4096}
	cmd.Stderr = capture
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	done := make(chan sshExit, 1)
	go func() { done <- sshExit{cmd.Wait()} }()
	waitSSH(t, func() bool { _, err := os.Stat(pidfile); return err == nil })
	cancel()
	select {
	case exit := <-done:
		if exit.err == nil {
			t.Fatal("expected interrupted process")
		}
	case <-time.After(3 * time.Second):
		t.Fatal("proxy shutdown blocked")
	}
	data, err := os.ReadFile(pidfile)
	if err != nil {
		t.Fatal(err)
	}
	pid, err := strconv.Atoi(strings.TrimSpace(string(data)))
	if err != nil {
		t.Fatal(err)
	}
	// linux can retain a killed orphan as a zombie until init reaps it.
	if runtime.GOOS == "linux" {
		stat, _ := os.ReadFile(fmt.Sprintf("/proc/%d/stat", pid))
		if len(stat) > 0 && !strings.Contains(string(stat), ") Z ") {
			t.Fatalf("proxy survived cancellation: %s", stat)
		}
	}
}

func TestSSHProbeSecurity(t *testing.T) {
	dir, err := os.MkdirTemp("/tmp", "ev-probe-")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = os.RemoveAll(dir) }()
	path := filepath.Join(dir, "s")
	listener, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	var status atomic.Int32
	status.Store(http.StatusOK)
	var api atomic.Int32
	api.Store(API)
	remote := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(int(status.Load()))
		_ = json.NewEncoder(w).Encode(Info{API: int(api.Load())})
	}), ReadHeaderTimeout: time.Second}
	go func() { _ = remote.Serve(listener) }()
	defer func() { _ = remote.Close() }()
	transport := &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			var d net.Dialer
			return d.DialContext(ctx, "unix", path)
		},
	}
	defer transport.CloseIdleConnections()
	client := &http.Client{Transport: transport, Timeout: time.Second}
	if err := os.Chmod(path, 0o600); err != nil {
		t.Fatal(err)
	}
	if sshProbe(t.Context(), client, path) == nil {
		t.Fatal("compatible private endpoint rejected")
	}
	status.Store(http.StatusForbidden)
	if sshProbe(t.Context(), client, path) != nil {
		t.Fatal("non-success status accepted")
	}
	status.Store(http.StatusOK)
	api.Store(API + 1)
	if sshProbe(t.Context(), client, path) != nil {
		t.Fatal("unsupported API accepted")
	}
	api.Store(API)
	if err := os.Chmod(path, 0o666); err != nil {
		t.Fatal(err)
	}
	if sshProbe(t.Context(), client, path) != nil {
		t.Fatal("public socket accepted")
	}
}

func TestSSHBoundedCapture(t *testing.T) {
	b := &limitedCapture{limit: 4096}
	data := bytes.Repeat([]byte("secret"), 10000)
	for range 3 {
		if n, err := b.Write(data); err != nil || n != len(data) {
			t.Fatalf("drain: %d %v", n, err)
		}
	}
	if b.Len() != 4096 {
		t.Fatalf("captured %d bytes", b.Len())
	}
}

func TestSSHIdentityCannotBeReplacedByPeer(t *testing.T) {
	h := &handler{checkouts: &checkoutCache{}}
	result := h.describeMachines(
		[]Machine{{Name: "ssh:mini", URL: "http://untrusted"}, {Name: "mini", DNS: "ssh:mini"}},
		[]Machine{{Name: "ssh:mini", Unix: "/private/s"}},
	)
	var matched []Machine
	for _, m := range result {
		if m.Named("ssh:mini") {
			matched = append(matched, m)
		}
	}
	if len(matched) != 1 || matched[0].Unix != "/private/s" {
		t.Fatalf("ambiguous target: %+v", matched)
	}
}

func TestSSHInvalidSettingsReportWithZeroWorkers(t *testing.T) {
	path := filepath.Join(t.TempDir(), "settings.json")
	if err := os.WriteFile(path, []byte(`{"ssh_workers":null}`), 0o600); err != nil {
		t.Fatal(err)
	}
	report := make(chan error, 1)
	manager := &sshWorkers{
		machines: make(map[string]Machine),
		report:   func(err error) { report <- err },
	}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan struct{})
	go func() { defer close(done); manager.run(ctx, path) }()
	select {
	case err := <-report:
		if !strings.Contains(err.Error(), "must be an array") {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		t.Fatal("missing diagnostic with zero workers")
	}
	if len(manager.snapshot()) != 0 {
		t.Fatal("invalid worker advertised")
	}
	cancel()
	<-done
}

func TestSSHPathsRejectOpenSSHExpansion(t *testing.T) {
	for _, path := range []string{"/tmp/%h.sock", "/tmp/${HOME}.sock", "/tmp/$HOME.sock"} {
		t.Run(path, func(t *testing.T) {
			for _, optional := range []bool{false, true} {
				if err := sshPath(path, optional); err == nil {
					t.Fatalf("accepted expandable path %q", path)
				}
			}
		})
	}
}

func TestSSHForwardArguments(t *testing.T) {
	worker := SSHWorker{Name: "mini", Host: "mini", Socket: "/remote/path with spaces/ev.sock"}
	got := forwardArgs("/tmp/control", "/tmp/local/s", worker)
	want := []string{
		"-F",
		"/dev/null",
		"-S",
		"/tmp/control",
		"-O",
		"forward",
		"-o",
		"ClearAllForwardings=no",
		"-o",
		"ExitOnForwardFailure=yes",
		"-L",
		"/tmp/local/s:/remote/path with spaces/ev.sock",
		"mini",
	}
	if !slices.Equal(got, want) {
		t.Fatalf("forward arguments: %#v, want %#v", got, want)
	}
}

func TestSSHSocketBackslash(t *testing.T) {
	w := SSHWorker{Name: "mini", Host: "mini", Socket: `/tmp/ev\.sock`}
	if err := validateSSHWorker(w); err == nil {
		t.Fatal("accepted remote socket backslash interpreted by OpenSSH forwarding parser")
	}
	w.Socket = "/tmp/ev.sock"
	w.Config = `/tmp/ssh\config`
	if err := validateSSHWorker(w); err != nil {
		t.Fatalf("literal config backslash rejected: %v", err)
	}
}
