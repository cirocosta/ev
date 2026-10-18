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

// probeTimeout bounds how long discovery waits for one machine.
const probeTimeout = 800 * time.Millisecond

// Machine is a device of the tailnet. URL is its ev server, empty when
// none answered.
type Machine struct {
	Name   string `json:"name"`
	DNS    string `json:"dns"`
	OS     string `json:"os"`
	Online bool   `json:"online"`
	Self   bool   `json:"self,omitzero"`
	URL    string `json:"url,omitzero"`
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
	machines, err := discover(r.Context(), h.config.Tailnet)
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, machines)
}

// discover lists the devices of the tailnet, finding the ev server of each
// online device on the ports servers use. This machine comes first.
func discover(ctx context.Context, t Tailnet) ([]Machine, error) {
	devices, err := t.Machines(ctx)
	if err != nil {
		return nil, err
	}
	machines := make([]Machine, len(devices))
	var wg sync.WaitGroup
	for i, d := range devices {
		machines[i] = Machine{Name: d.Name, DNS: d.DNS, OS: d.OS, Online: d.Online, Self: d.Self}
		if d.Self || !d.Online || !d.Addr().IsValid() || phone(d.OS) {
			continue
		}
		wg.Go(func() { machines[i].URL = probe(ctx, d) })
	}
	wg.Wait()
	slices.SortFunc(machines[1:], func(x, y Machine) int { return strings.Compare(x.Name, y.Name) })
	return machines, nil
}

// phone reports a mobile device, which cannot run an ev server and may
// drop probes silently, making discovery wait.
func phone(os string) bool {
	return strings.EqualFold(os, "iOS") || strings.EqualFold(os, "android")
}

// probe asks every server port of device at once and returns the lowest
// one whose server speaks this API.
func probe(ctx context.Context, device tailnet.Machine) string {
	ctx, cancel := context.WithTimeout(ctx, probeTimeout)
	defer cancel()
	urls := make([]string, len(Ports))
	var wg sync.WaitGroup
	for i, port := range Ports {
		url := "http://" + net.JoinHostPort(device.Addr().String(), strconv.Itoa(port))
		wg.Go(func() {
			if speaks(ctx, url) {
				urls[i] = url
			}
		})
	}
	wg.Wait()
	for _, url := range urls {
		if url != "" {
			return url
		}
	}
	return ""
}

// speaks reports whether an ev server of this API answers at url and
// admits this machine.
func speaks(ctx context.Context, url string) bool {
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, url+"/v1/info", nil)
	if err != nil {
		return false
	}
	response, err := probeClient.Do(request)
	if err != nil {
		return false
	}
	defer func() { _ = response.Body.Close() }()
	var info Info
	return json.NewDecoder(response.Body).Decode(&info) == nil && info.API == API
}

var probeClient = &http.Client{
	Transport: &http.Transport{Proxy: nil},
	CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	},
}
