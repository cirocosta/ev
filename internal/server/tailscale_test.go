package server

import (
	"context"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/tailnet"
)

// fakeTailnet answers whois with the owner of each remote host.
type fakeTailnet struct {
	owners map[string]int64
	calls  int
}

func (f *fakeTailnet) Machines(context.Context) ([]tailnet.Machine, error) {
	self := tailnet.Machine{
		Name:  "here",
		Addrs: []netip.Addr{netip.MustParseAddr("127.0.0.1")},
		User:  7,
	}
	return []tailnet.Machine{self}, nil
}

func (f *fakeTailnet) WhoIs(_ context.Context, remote string) (tailnet.Caller, error) {
	f.calls++
	host, _, _ := net.SplitHostPort(remote)
	return tailnet.Caller{User: f.owners[host], Machine: host}, nil
}

func request(t *testing.T, h http.Handler, remote string, header http.Header) int {
	t.Helper()
	r := httptest.NewRequest(http.MethodGet, "/", nil)
	r.RemoteAddr = remote
	for k, v := range header {
		r.Header[k] = v
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w.Code
}

func TestOnlyTheOwnersDevicesGetIn(t *testing.T) {
	fake := &fakeTailnet{owners: map[string]int64{"100.0.0.1": 7, "100.0.0.2": 9}}
	o := &owners{tailnet: fake, owner: 7, seen: make(map[string]time.Time)}
	ok := http.HandlerFunc(
		func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusOK) },
	)
	h := authenticate(ok, "secret", o.check)
	if code := request(t, h, "100.0.0.1:1234", nil); code != http.StatusOK {
		t.Fatalf("owner's device = %d", code)
	}
	if code := request(t, h, "100.0.0.1:1234", nil); code != http.StatusOK || fake.calls != 1 {
		t.Fatalf("second request = %d after %d whois calls", code, fake.calls)
	}
	if code := request(t, h, "100.0.0.2:1234", nil); code != http.StatusUnauthorized {
		t.Fatalf("another owner's device = %d", code)
	}
	token := http.Header{"Authorization": {"Bearer secret"}}
	if code := request(t, h, "100.0.0.2:1234", token); code != http.StatusOK {
		t.Fatalf("another owner's device with the token = %d", code)
	}
	browser := http.Header{"Origin": {"https://example.com"}}
	if code := request(t, h, "100.0.0.1:1234", browser); code != http.StatusForbidden {
		t.Fatalf("browser = %d", code)
	}
}

// serveTailnet serves o on its tailnet listener and returns its address.
func serveTailnet(t *testing.T, o Options) string {
	t.Helper()
	e, err := listenTailnet(t.Context(), o)
	if err != nil {
		t.Fatal(err)
	}
	server := &http.Server{Handler: e.handler}
	go func() { _ = server.Serve(e.listener) }()
	t.Cleanup(func() { _ = server.Close() })
	return e.listener.Addr().String()
}

// TestTheTailnetEndpointNeedsNoToken serves the API on the fake tailnet
// address: the owner's device reaches it without a token.
func TestTheTailnetEndpointNeedsNoToken(t *testing.T) {
	fake := &fakeTailnet{owners: map[string]int64{"127.0.0.1": 7}}
	address := serveTailnet(t, Options{Config: Config{Build: "b", Tailnet: fake}, Token: "secret"})
	response, err := http.Get("http://" + address + "/v1/info")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = response.Body.Close() }()
	var info Info
	if err := json.NewDecoder(response.Body).
		Decode(&info); err != nil ||
		response.StatusCode != http.StatusOK ||
		info.Name != "here" {
		t.Fatalf("info = %d %+v, %v", response.StatusCode, info, err)
	}
}

// TestDiscoveryFindsServersOfTheTailnet lists a fake tailnet with one
// machine whose ev server listens on a port of the range.
func TestDiscoveryFindsServersOfTheTailnet(t *testing.T) {
	fake := &fakeTailnet{owners: map[string]int64{"127.0.0.1": 7}}
	address := serveTailnet(t, Options{Config: Config{Build: "b", Tailnet: fake}})
	peers := &peerTailnet{fake}
	machines, err := newDiscovery(peers).discover(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if len(machines) != 2 || !machines[0].Self ||
		machines[1].URL != "http://"+address ||
		machines[1].Host == nil || machines[1].Host.CPUs == 0 || machines[1].Build != "b" {
		t.Fatalf("machines = %+v", machines)
	}
}

// peerTailnet shows the fake machine as a peer next to this machine.
type peerTailnet struct{ *fakeTailnet }

func (p *peerTailnet) Machines(ctx context.Context) ([]tailnet.Machine, error) {
	self := tailnet.Machine{Name: "self", Self: true, Online: true}
	peers, err := p.fakeTailnet.Machines(ctx)
	if err != nil {
		return nil, err
	}
	peers[0].Online = true
	return append([]tailnet.Machine{self}, peers...), nil
}

// noTailnet is a machine where Tailscale does not run.
type noTailnet struct{}

func (noTailnet) Machines(context.Context) ([]tailnet.Machine, error) {
	return nil, tailnet.ErrUnavailable
}

func (noTailnet) WhoIs(context.Context, string) (tailnet.Caller, error) {
	return tailnet.Caller{}, tailnet.ErrUnavailable
}

// without Tailscale, /v1/machines is not found, so that clients fall back
// to this machine alone.
func TestMachinesWithoutTailscaleIsNotFound(t *testing.T) {
	h := Handler(Config{Tailnet: noTailnet{}, Dir: t.TempDir()}, true, "")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, httptest.NewRequest(http.MethodGet, "/v1/machines", nil))
	if w.Code != http.StatusNotFound || !strings.Contains(w.Body.String(), CodeNotFound) {
		t.Fatalf("machines = %d %s", w.Code, w.Body)
	}
}

// the local socket names this machine once the tailnet listener starts, so
// that children learn their parent's machine.
func TestRunNamesTheMachineOnTheSocket(t *testing.T) {
	free, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	port := free.Addr().(*net.TCPAddr).Port
	_ = free.Close()
	ports := Ports
	Ports = []int{port}
	t.Cleanup(func() { Ports = ports })
	dir, err := os.MkdirTemp("", "ev")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	manager, _ := newManager(t)
	ctx, cancel := context.WithCancel(t.Context())
	ready := make(chan struct{})
	done := make(chan error, 1)
	go func() {
		done <- Run(ctx, Options{
			Config: Config{Sessions: manager, Dir: dir, Tailnet: &fakeTailnet{}},
			Lock:   filepath.Join(dir, "lock"),
			Socket: filepath.Join(dir, "s"),
			Ready:  func(string) { close(ready) },
		})
	}()
	<-ready
	local := &http.Client{Transport: &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			var d net.Dialer
			return d.DialContext(ctx, "unix", filepath.Join(dir, "s"))
		},
	}}
	response, err := local.Get("http://ev/v1/info")
	if err != nil {
		t.Fatal(err)
	}
	var info Info
	err = json.NewDecoder(response.Body).Decode(&info)
	_ = response.Body.Close()
	if err != nil || info.Name != "here" {
		t.Fatalf("info = %+v, %v", info, err)
	}
	cancel()
	if err := <-done; err != nil {
		t.Fatal(err)
	}
}
