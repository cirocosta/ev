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

// Machine is a device of the tailnet. URL is its ev server, empty when
// none answered; Host describes the machine when its server answered.
type Machine struct {
	Name   string `json:"name"`
	DNS    string `json:"dns"`
	OS     string `json:"os"`
	Online bool   `json:"online"`
	Self   bool   `json:"self,omitzero"`
	URL    string `json:"url,omitzero"`
	Host   *Host  `json:"host,omitzero"`
}

// Named reports whether name is the machine's name or DNS name, ignoring
// case and a trailing dot.
func (m Machine) Named(name string) bool {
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
	if h.config.Tailnet == nil {
		fail(
			w,
			http.StatusNotFound,
			CodeNotFound,
			errors.New("this server does not serve a tailnet"),
		)
		return
	}
	machines, err := h.discovery.list(r.Context())
	if err != nil {
		failWith(w, err)
		return
	}
	// the cached result is shared: describe this machine on a copy, fresh
	machines = slices.Clone(machines)
	for i := range machines {
		if machines[i].Self {
			machines[i].Host = h.host()
		}
	}
	reply(w, machines)
}

// discovery finds the ev servers of a tailnet. It remembers where each
// peer last answered and reuses a recent result.
type discovery struct {
	tailnet Tailnet
	// ask reports whether an ev server of this API answers at a URL, and
	// the host it describes.
	ask func(ctx context.Context, url string) (*Host, bool)

	// mu is held for a whole refresh, so that concurrent requests wait
	// for one refresh instead of starting their own.
	mu       sync.Mutex
	machines []Machine
	at       time.Time
	// last maps a peer's name to the URL where its server last answered.
	last map[string]string
}

func newDiscovery(t Tailnet) *discovery {
	return &discovery{tailnet: t, ask: speaks, last: make(map[string]string)}
}

// list returns the machines of the tailnet, from a result younger than
// reuseFor when there is one. A failed refresh is not kept.
func (d *discovery) list(ctx context.Context) ([]Machine, error) {
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.machines != nil && time.Since(d.at) < reuseFor {
		return d.machines, nil
	}
	machines, err := d.discover(ctx)
	if err != nil {
		return nil, err
	}
	d.machines, d.at = machines, time.Now()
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
		wg.Go(func() { machines[i].URL, machines[i].Host = d.probe(ctx, device, last) })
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
) (string, *Host) {
	ctx, cancel := context.WithTimeout(ctx, probeTimeout)
	defer cancel()
	if last != "" {
		if host, ok := d.ask(ctx, last); ok {
			return last, host
		}
	}
	return d.scan(ctx, device, last)
}

// scan asks every server port of device but skip at once and returns the
// lowest one whose server speaks this API.
func (d *discovery) scan(ctx context.Context, device tailnet.Machine, skip string) (string, *Host) {
	urls := make([]string, len(Ports))
	hosts := make([]*Host, len(Ports))
	var wg sync.WaitGroup
	for i, port := range Ports {
		url := "http://" + net.JoinHostPort(device.Addr().String(), strconv.Itoa(port))
		if url == skip {
			continue
		}
		wg.Go(func() {
			if host, ok := d.ask(ctx, url); ok {
				urls[i], hosts[i] = url, host
			}
		})
	}
	wg.Wait()
	for i, url := range urls {
		if url != "" {
			return url, hosts[i]
		}
	}
	return "", nil
}

// speaks reports whether an ev server of this API answers at url and
// admits this machine, and the host it describes.
func speaks(ctx context.Context, url string) (*Host, bool) {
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
	return info.Host, true
}

var probeClient = &http.Client{
	Transport: &http.Transport{Proxy: nil},
	CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	},
}
