package server

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/tailnet"
)

const (
	// probeTimeout bounds how long discovery waits for one machine.
	probeTimeout = 800 * time.Millisecond
	// reuseFor is how long a discovery result answers later requests, so
	// that a client asking twice in a row does not probe twice.
	reuseFor = 5 * time.Second
)

// Machine describes a tailnet device or an explicitly configured SSH worker.
// URL and Unix are mutually exclusive endpoints; both are empty when offline.
// Unix is a host-local absolute socket path, returned only to trusted clients.
type Machine struct {
	Name       string `json:"name"`
	Unix       string `json:"unix,omitzero"`
	Diagnostic string `json:"diagnostic,omitzero"`
	DNS        string `json:"dns"`
	OS         string `json:"os"`
	Online     bool   `json:"online"`
	Self       bool   `json:"self,omitzero"`
	URL        string `json:"url,omitzero"`
	Host       *Host  `json:"host,omitzero"`
	Build      string `json:"build,omitzero"`
}

// Named reports whether name is the machine's name or DNS name, ignoring
// case and a trailing dot.
func (m Machine) Named(name string) bool {
	if name == "" {
		return false
	}
	if strings.HasPrefix(strings.ToLower(m.Name), "ssh:") ||
		strings.HasPrefix(strings.ToLower(name), "ssh:") {
		return strings.EqualFold(m.Name, name)
	}
	return strings.EqualFold(m.Name, name) ||
		strings.EqualFold(strings.TrimSuffix(m.DNS, "."), strings.TrimSuffix(name, "."))
}

// machines lists the tailnet for a local client. The server does it, and
// not the client, because it keeps the connection to the Tailscale daemon
// open, which on macOS is slow to establish.
func (h *handler) machines(w http.ResponseWriter, r *http.Request) {
	if !h.trusted {
		fail(w, http.StatusForbidden, CodeForbidden, errors.New("ask the server on its machine"))
		return
	}
	var workers []Machine
	if h.config.Workers != nil {
		workers = h.config.Workers()
	}
	if h.config.Tailnet == nil && len(workers) == 0 {
		fail(
			w,
			http.StatusNotFound,
			CodeNotFound,
			errors.New("this server does not serve a tailnet"),
		)
		return
	}
	var machines []Machine
	var err error
	if h.config.Tailnet != nil {
		machines, err = h.discovery.listWithRefresh(
			r.Context(),
			r.URL.Query().Get("refresh") == "true",
		)
	}
	if err != nil && len(workers) == 0 {
		failWith(w, err)
		return
	}
	reply(w, h.describeMachines(machines, workers))
}

func (h *handler) describeMachines(machines, workers []Machine) []Machine {
	// the cached result is shared: describe this machine on a copy, fresh
	machines = slices.DeleteFunc(
		slices.Clone(machines),
		func(m Machine) bool { return strings.HasPrefix(strings.ToLower(m.Name), "ssh:") },
	)
	if len(workers) > 0 && !slices.ContainsFunc(machines, func(m Machine) bool { return m.Self }) {
		name := h.serverName()
		if name == "" {
			name = "local"
		}
		machines = append([]Machine{{Name: name, Self: true, Online: true}}, machines...)
	}
	machines = append(machines, workers...)
	for i := range machines {
		if machines[i].Self {
			machines[i].Host = h.host()
			machines[i].OS = machines[i].Host.OS
			machines[i].Build = h.config.Build
		}
	}
	return machines
}

// discovery finds the ev servers of a tailnet. It remembers where each
// peer last answered and reuses a recent result.
type discovery struct {
	tailnet Tailnet
	// ask reports whether an ev server of this API answers at a URL, and
	// how it describes itself.
	ask func(ctx context.Context, url string) (*Info, bool)

	// mu is held for a whole refresh, so that concurrent requests wait
	// for one refresh instead of starting their own.
	mu       sync.Mutex
	machines []Machine
	at       time.Time
	// last maps a peer's name to the URL where its server last answered.
	last map[string]string
	// found, when set, hears of each refreshed list.
	found func([]Machine)
}

// servers maps the other machines of a list to whether an ev server
// answered on each.
func servers(machines []Machine) map[string]bool {
	out := make(map[string]bool, len(machines))
	for _, m := range machines {
		if !m.Self {
			out[m.Name] = m.URL != ""
		}
	}
	return out
}

func newDiscovery(t Tailnet) *discovery {
	return &discovery{tailnet: t, ask: speaks, last: make(map[string]string)}
}

// list returns the machines of the tailnet, from a result younger than
// reuseFor when there is one. A failed refresh is not kept.
func (d *discovery) list(ctx context.Context) ([]Machine, error) {
	return d.listWithRefresh(ctx, false)
}

// listWithRefresh serializes forced probes with ordinary discovery requests.
func (d *discovery) listWithRefresh(ctx context.Context, refresh bool) ([]Machine, error) {
	d.mu.Lock()
	defer d.mu.Unlock()
	if !refresh && d.machines != nil && time.Since(d.at) < reuseFor {
		return d.machines, nil
	}
	machines, err := d.discover(ctx)
	if err != nil {
		return nil, err
	}
	d.machines, d.at = machines, time.Now()
	if d.found != nil {
		d.found(machines)
	}
	return machines, nil
}

// discover lists the devices of the tailnet, finding the ev server of each
// online device on the ports servers use. This machine comes first.
func (d *discovery) discover(ctx context.Context) ([]Machine, error) {
	devices, err := d.tailnet.Machines(ctx)
	if err != nil {
		return nil, err
	}
	machines := make([]Machine, len(devices))
	var wg sync.WaitGroup
	for i, device := range devices {
		machines[i] = Machine{
			Name:   device.Name,
			DNS:    device.DNS,
			OS:     device.OS,
			Online: device.Online,
			Self:   device.Self,
		}
		if device.Self || !device.Online || !device.Addr().IsValid() || phone(device.OS) {
			continue
		}
		last := d.last[device.Name]
		wg.Go(func() { machines[i].answered(d.probe(ctx, device, last)) })
	}
	wg.Wait()
	for _, m := range machines {
		if m.URL != "" {
			d.last[m.Name] = m.URL
		}
	}
	slices.SortFunc(machines[1:], func(x, y Machine) int { return strings.Compare(x.Name, y.Name) })
	return machines, nil
}

// answered records where the machine's server answered and how it
// described itself; nil info leaves both empty.
func (m *Machine) answered(url string, info *Info) {
	m.URL = url
	if info != nil {
		m.Host, m.Build = info.Host, info.Build
	}
}

// phone reports a mobile device, which cannot run an ev server and may
// drop probes silently, making discovery wait.
func phone(os string) bool {
	return strings.EqualFold(os, "iOS") || strings.EqualFold(os, "android")
}

// probe asks last, where the device's server answered before, and then
// the other ports. One timeout covers both: a device that does not answer
// on one port is unlikely to answer on another.
func (d *discovery) probe(
	ctx context.Context,
	device tailnet.Machine,
	last string,
) (string, *Info) {
	ctx, cancel := context.WithTimeout(ctx, probeTimeout)
	defer cancel()
	if last != "" {
		if info, ok := d.ask(ctx, last); ok {
			return last, info
		}
	}
	return d.scan(ctx, device, last)
}

// scan asks every server port of device but skip at once and returns the
// lowest one whose server speaks this API.
func (d *discovery) scan(ctx context.Context, device tailnet.Machine, skip string) (string, *Info) {
	urls := make([]string, len(Ports))
	infos := make([]*Info, len(Ports))
	var wg sync.WaitGroup
	for i, port := range Ports {
		url := "http://" + net.JoinHostPort(device.Addr().String(), strconv.Itoa(port))
		if url == skip {
			continue
		}
		wg.Go(func() {
			if info, ok := d.ask(ctx, url); ok {
				urls[i], infos[i] = url, info
			}
		})
	}
	wg.Wait()
	for i, url := range urls {
		if url != "" {
			return url, infos[i]
		}
	}
	return "", nil
}

// speaks reports whether an ev server of this API answers at url and
// admits this machine, and how it describes itself.
func speaks(ctx context.Context, url string) (*Info, bool) {
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, url+"/v1/info", nil)
	if err != nil {
		return nil, false
	}
	response, err := probeClient.Do(request)
	if err != nil {
		return nil, false
	}
	defer func() { _ = response.Body.Close() }()
	var info Info
	if json.NewDecoder(response.Body).Decode(&info) != nil || info.API != API {
		return nil, false
	}
	return &info, true
}

var probeClient = &http.Client{
	Transport: &http.Transport{Proxy: nil},
	CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	},
}
