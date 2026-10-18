// Package tailnet asks the local Tailscale daemon about the machines of the
// tailnet and about who is calling, the way the tailscale command does, but
// without needing that command.
package tailnet

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

// ErrUnavailable reports that no Tailscale daemon could be reached.
var ErrUnavailable = errors.New("tailscale is not running here")

const requestTimeout = 5 * time.Second

// Machine is a device of the tailnet.
type Machine struct {
	// Name is the first label of the MagicDNS name, such as "xps".
	Name   string
	DNS    string
	OS     string
	Addrs  []netip.Addr
	Online bool
	// User is the owner's id; tagged devices have none.
	User int64
	Self bool
}

// Addr returns the IPv4 address of the machine, or its first address.
func (m Machine) Addr() netip.Addr {
	for _, a := range m.Addrs {
		if a.Is4() {
			return a
		}
	}
	if len(m.Addrs) > 0 {
		return m.Addrs[0]
	}
	return netip.Addr{}
}

// Caller identifies the device behind a connection.
type Caller struct {
	User    int64
	Login   string
	Machine string
}

// Daemon is a connection to the local Tailscale daemon.
type Daemon struct {
	client *http.Client
	token  string
}

// Open finds the local Tailscale daemon: the macOS app through the port and
// token it publishes for the tailscale command, or tailscaled through its
// socket.
func Open() (*Daemon, error) {
	if port, token, ok := macCredentials(); ok {
		return newDaemon("tcp", "127.0.0.1:"+port, token), nil
	}
	for _, path := range sockets {
		if info, err := os.Stat(path); err == nil && info.Mode()&os.ModeSocket != 0 {
			return newDaemon("unix", path, ""), nil
		}
	}
	return nil, ErrUnavailable
}

var sockets = []string{
	"/var/run/tailscale/tailscaled.sock",
	"/run/tailscale/tailscaled.sock",
	"/var/run/tailscaled.socket",
}

func newDaemon(network, address, token string) *Daemon {
	dial := func(ctx context.Context, _, _ string) (net.Conn, error) {
		var d net.Dialer
		return d.DialContext(ctx, network, address)
	}
	return &Daemon{
		client: &http.Client{
			Transport: &http.Transport{DialContext: dial},
			Timeout:   requestTimeout,
		},
		token: token,
	}
}

// macCredentials reads the port and token that the macOS app publishes:
// the App Store app names a file sameuserproof-PORT-TOKEN in its group
// container; the standalone app links /Library/Tailscale/ipnport to the
// port and writes the token to sameuserproof-PORT.
func macCredentials() (port, token string, ok bool) {
	home, _ := os.UserHomeDir()
	containers, _ := filepath.Glob(
		filepath.Join(home, "Library", "Group Containers", "*.group.io.tailscale.ipn.macos"),
	)
	for _, dir := range containers {
		entries, _ := os.ReadDir(dir)
		for _, entry := range entries {
			rest, found := strings.CutPrefix(entry.Name(), "sameuserproof-")
			if port, token, ok = strings.Cut(rest, "-"); found && ok {
				return port, token, true
			}
		}
	}
	port, err := os.Readlink("/Library/Tailscale/ipnport")
	if err != nil {
		return "", "", false
	}
	data, err := os.ReadFile("/Library/Tailscale/sameuserproof-" + port)
	token = strings.TrimSpace(string(data))
	return port, token, err == nil && token != ""
}

// Lazy opens the daemon on first use, so that a slow first contact (macOS
// checks a program's access to the Tailscale app's files) does not delay
// its caller. If the daemon cannot be reached then, it never is.
type Lazy struct {
	once   sync.Once
	daemon *Daemon
	err    error
}

func (l *Lazy) open() (*Daemon, error) {
	l.once.Do(func() { l.daemon, l.err = Open() })
	return l.daemon, l.err
}

// Available reports whether Tailscale runs here; false for a nil Lazy.
func (l *Lazy) Available() bool {
	if l == nil {
		return false
	}
	_, err := l.open()
	return err == nil
}

// Machines returns this machine and the others of the tailnet.
func (l *Lazy) Machines(ctx context.Context) ([]Machine, error) {
	d, err := l.open()
	if err != nil {
		return nil, err
	}
	return d.Machines(ctx)
}

// WhoIs identifies the device behind the remote address of a connection.
func (l *Lazy) WhoIs(ctx context.Context, remote string) (Caller, error) {
	d, err := l.open()
	if err != nil {
		return Caller{}, err
	}
	return d.WhoIs(ctx, remote)
}

// Machines returns this machine and the others of the tailnet.
func (d *Daemon) Machines(ctx context.Context) ([]Machine, error) {
	var status struct {
		Self *node
		Peer map[string]*node
	}
	if err := d.get(ctx, "/localapi/v0/status", &status); err != nil {
		return nil, err
	}
	if status.Self == nil {
		return nil, errors.New("tailscale reported no status for this machine")
	}
	self := status.Self.machine()
	self.Self, self.Online = true, true
	machines := []Machine{self}
	for _, peer := range status.Peer {
		machines = append(machines, peer.machine())
	}
	return machines, nil
}

// WhoIs identifies the device behind the remote address of a connection.
func (d *Daemon) WhoIs(ctx context.Context, remote string) (Caller, error) {
	var who struct {
		Node        *node
		UserProfile *struct {
			ID        int64
			LoginName string
		}
	}
	if err := d.get(ctx, "/localapi/v0/whois?addr="+url.QueryEscape(remote), &who); err != nil {
		return Caller{}, err
	}
	if who.Node == nil {
		return Caller{}, fmt.Errorf("tailscale does not know %s", remote)
	}
	caller := Caller{Machine: who.Node.machine().Name}
	if who.UserProfile != nil {
		caller.User, caller.Login = who.UserProfile.ID, who.UserProfile.LoginName
	}
	return caller, nil
}

// node is the part of a Tailscale node description that ev uses. The
// status and whois answers name the same fields differently.
type node struct {
	HostName     string
	DNSName      string
	Name         string
	OS           string
	TailscaleIPs []netip.Addr
	Addresses    []netip.Prefix
	Online       bool
	UserID       int64
	User         int64
}

func (n *node) machine() Machine {
	dns := strings.TrimSuffix(n.DNSName+n.Name, ".")
	name, _, _ := strings.Cut(dns, ".")
	addrs := n.TailscaleIPs
	for _, prefix := range n.Addresses {
		addrs = append(addrs, prefix.Addr())
	}
	return Machine{
		Name:   name,
		DNS:    dns,
		OS:     n.OS,
		Addrs:  addrs,
		Online: n.Online,
		User:   n.UserID + n.User,
	}
}

func (d *Daemon) get(ctx context.Context, path string, out any) error {
	request, err := http.NewRequestWithContext(
		ctx,
		http.MethodGet,
		"http://local-tailscaled.sock"+path,
		nil,
	)
	if err != nil {
		return err
	}
	if d.token != "" {
		request.SetBasicAuth("", d.token)
	}
	response, err := d.client.Do(request)
	if err != nil {
		return fmt.Errorf("%w: %w", ErrUnavailable, err)
	}
	defer func() { _ = response.Body.Close() }()
	data, err := io.ReadAll(io.LimitReader(response.Body, 8<<20))
	if err != nil {
		return err
	}
	if response.StatusCode != http.StatusOK {
		return fmt.Errorf("tailscale %s: %s", path, strings.TrimSpace(string(data)))
	}
	return json.Unmarshal(data, out)
}
