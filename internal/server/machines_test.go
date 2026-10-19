package server

import (
	"context"
	"net/netip"
	"sync"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/internal/tailnet"
)

// fakePeers is a tailnet of this machine and one peer, "xps", whose ev
// server answers at the URLs in live.
type fakePeers struct {
	mu    sync.Mutex
	live  map[string]bool
	asked []string
	lists atomic.Int32
	// block, when set, holds every probe until it is closed; entered
	// receives a value as each held probe starts.
	block   chan struct{}
	entered chan struct{}
}

func (f *fakePeers) Machines(context.Context) ([]tailnet.Machine, error) {
	f.lists.Add(1)
	return []tailnet.Machine{
		{Name: "self", Self: true, Online: true},
		{
			Name:   "phone",
			OS:     "iOS",
			Online: true,
			Addrs:  []netip.Addr{netip.MustParseAddr("100.0.0.3")},
		},
		{
			Name:   "xps",
			OS:     "linux",
			Online: true,
			Addrs:  []netip.Addr{netip.MustParseAddr("100.0.0.2")},
		},
	}, nil
}

func (f *fakePeers) WhoIs(context.Context, string) (tailnet.Caller, error) {
	return tailnet.Caller{}, nil
}

func (f *fakePeers) ask(_ context.Context, url string) (*Info, bool) {
	if f.block != nil {
		f.entered <- struct{}{}
		<-f.block
	}
	f.mu.Lock()
	defer f.mu.Unlock()
	f.asked = append(f.asked, url)
	if !f.live[url] {
		return nil, false
	}
	return &Info{API: API, Build: "v1", Host: &Host{OS: "linux", CPUs: 16, Load1: 0.4}}, true
}

// probes returns the URLs asked since the last call.
func (f *fakePeers) probes() []string {
	f.mu.Lock()
	defer f.mu.Unlock()
	asked := f.asked
	f.asked = nil
	return asked
}

func (f *fakePeers) move(url string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.live = map[string]bool{url: true}
}

func newFakeDiscovery(f *fakePeers) *discovery {
	d := newDiscovery(f)
	d.ask = f.ask
	return d
}

// expire makes the cached result too old to reuse.
func expire(d *discovery) {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.at = d.at.Add(-reuseFor)
}

func xps(t *testing.T, machines []Machine) Machine {
	t.Helper()
	for _, m := range machines {
		if m.Name == "xps" {
			return m
		}
	}
	t.Fatalf("no xps in %+v", machines)
	return Machine{}
}

const (
	xps7448 = "http://100.0.0.2:7448"
	xps7449 = "http://100.0.0.2:7449"
)

// TestDiscoveryKeepsTheHostAndRemembersThePort finds a peer, keeps its
// host facts, asks its port first next time, and finds it again after it
// moves to another port.
func TestDiscoveryKeepsTheHostAndRemembersThePort(t *testing.T) {
	f := &fakePeers{live: map[string]bool{xps7448: true}}
	d := newFakeDiscovery(f)
	machines, err := d.discover(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	m := xps(t, machines)
	if m.URL != xps7448 || m.Host == nil || m.Host.CPUs != 16 || m.Build != "v1" {
		t.Fatalf("xps = %+v", m)
	}
	if asked := f.probes(); len(asked) != len(Ports) {
		t.Fatalf("first discovery asked %v, want every port of xps only", asked)
	}
	if m, _ := d.discover(t.Context()); xps(t, m).URL != xps7448 {
		t.Fatalf("second discovery = %+v", m)
	}
	if asked := f.probes(); len(asked) != 1 || asked[0] != xps7448 {
		t.Fatalf("second discovery asked %v, want only the remembered port", asked)
	}
	f.move(xps7449)
	if m, _ := d.discover(t.Context()); xps(t, m).URL != xps7449 {
		t.Fatalf("after the move = %+v", m)
	}
	if asked := f.probes(); len(asked) != len(Ports) || asked[0] != xps7448 {
		t.Fatalf("after the move asked %v, want the remembered port, then the others", asked)
	}
	if m, _ := d.discover(t.Context()); xps(t, m).URL != xps7449 {
		t.Fatalf("after the move, again = %+v", m)
	}
	if asked := f.probes(); len(asked) != 1 || asked[0] != xps7449 {
		t.Fatalf("after the move, again asked %v", asked)
	}
}

// TestDiscoveryReusesARecentResult answers from the last result for
// reuseFor, without asking the tailnet or the peers, and refreshes after.
func TestDiscoveryReusesARecentResult(t *testing.T) {
	f := &fakePeers{live: map[string]bool{xps7448: true}}
	d := newFakeDiscovery(f)
	for range 3 {
		if _, err := d.list(t.Context()); err != nil {
			t.Fatal(err)
		}
	}
	if lists, asked := f.lists.Load(), f.probes(); lists != 1 || len(asked) != len(Ports) {
		t.Fatalf("within %v: %d tailnet lists, probes %v", reuseFor, lists, asked)
	}
	expire(d)
	machines, err := d.list(t.Context())
	if err != nil || xps(t, machines).URL != xps7448 {
		t.Fatalf("refresh = %+v, %v", machines, err)
	}
	if lists, asked := f.lists.Load(), f.probes(); lists != 2 || len(asked) != 1 {
		t.Fatalf("after %v: %d tailnet lists, probes %v", reuseFor, lists, asked)
	}
}

// TestDiscoveryRefreshesOnceForConcurrentRequests holds the probe while
// several requests arrive: they all get the result of one refresh.
func TestDiscoveryRefreshesOnceForConcurrentRequests(t *testing.T) {
	const callers = 8
	f := &fakePeers{
		live:    map[string]bool{xps7448: true},
		block:   make(chan struct{}),
		entered: make(chan struct{}, callers*len(Ports)),
	}
	d := newFakeDiscovery(f)
	results := make([][]Machine, callers)
	var wg sync.WaitGroup
	for i := range callers {
		wg.Go(func() {
			machines, err := d.list(t.Context())
			if err != nil {
				t.Error(err)
			}
			results[i] = machines
		})
	}
	<-f.entered // a refresh is under way while the callers arrive
	close(f.block)
	wg.Wait()
	if lists, asked := f.lists.Load(), f.probes(); lists != 1 || len(asked) != len(Ports) {
		t.Fatalf("%d callers: %d tailnet lists, probes %v", callers, lists, asked)
	}
	for _, machines := range results {
		if xps(t, machines).URL != xps7448 {
			t.Fatalf("result = %+v", machines)
		}
	}
}
