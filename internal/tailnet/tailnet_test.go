package tailnet

import (
	"encoding/json"
	"os"
	"testing"
)

func TestNodesFromStatusAndWhois(t *testing.T) {
	var status node
	err := json.Unmarshal([]byte(`{"HostName":"Ciro's Mac","DNSName":"mac.tail1.ts.net.",
		"OS":"macOS","TailscaleIPs":["100.1.2.3","fd7a::1"],"Online":true,"UserID":7}`), &status)
	if err != nil {
		t.Fatal(err)
	}
	m := status.machine()
	if m.Name != "mac" || m.DNS != "mac.tail1.ts.net" || m.User != 7 || !m.Online ||
		m.Addr().String() != "100.1.2.3" {
		t.Fatalf("status machine = %+v", m)
	}
	var whois node
	err = json.Unmarshal([]byte(`{"Name":"xps.tail1.ts.net.","User":7,
		"Addresses":["100.4.5.6/32"],"Online":null}`), &whois)
	if err != nil {
		t.Fatal(err)
	}
	if m := whois.machine(); m.Name != "xps" || m.User != 7 || m.Addr().String() != "100.4.5.6" {
		t.Fatalf("whois machine = %+v", m)
	}
}

// TestLiveDaemon talks to the Tailscale daemon of this machine when
// EV_TAILNET_TEST is set.
func TestLiveDaemon(t *testing.T) {
	if os.Getenv("EV_TAILNET_TEST") == "" {
		t.Skip("set EV_TAILNET_TEST=1 to talk to the local Tailscale daemon")
	}
	d, err := Open()
	if err != nil {
		t.Fatal(err)
	}
	machines, err := d.Machines(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	for _, m := range machines {
		t.Logf("%+v", m)
	}
	self := machines[0]
	caller, err := d.WhoIs(t.Context(), self.Addr().String()+":1")
	if err != nil || caller.User != self.User {
		t.Fatalf("whois self = %+v, %v", caller, err)
	}
	t.Logf("whois self = %+v", caller)
}
