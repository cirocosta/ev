package server

import (
	"context"
	"crypto/subtle"
	"errors"
	"fmt"
	"net"
	"net/http"
	"strconv"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/tailnet"
)

// Ports holds the ports a tailnet server tries, in order. Clients look for
// servers on the same ports.
var Ports = []int{7448, 7449, 7450, 7451, 7452, 7453, 7454, 7455, 7456, 7457}

// callerTTL is how long a device that whois admitted stays admitted
// without asking again.
const callerTTL = time.Minute

// Tailnet is what the server needs from the local Tailscale daemon.
type Tailnet interface {
	Machines(ctx context.Context) ([]tailnet.Machine, error)
	WhoIs(ctx context.Context, remote string) (tailnet.Caller, error)
}

// listenTailnet listens on the first free port of this machine's Tailscale
// address and admits the devices of the machine's owner.
func listenTailnet(ctx context.Context, o Options) (endpoint, error) {
	machines, err := o.Tailnet.Machines(ctx)
	if err != nil {
		return endpoint{}, err
	}
	self := machines[0]
	if !self.Addr().IsValid() || self.User == 0 {
		return endpoint{}, errors.New("this machine has no Tailscale address or owner")
	}
	var listener net.Listener
	for _, port := range Ports {
		address := net.JoinHostPort(self.Addr().String(), strconv.Itoa(port))
		if listener, err = net.Listen("tcp", address); err == nil {
			break
		}
	}
	if err != nil {
		return endpoint{}, err
	}
	o.Name = self.Name
	if o.learned != nil {
		o.learned.Store(&self.Name)
	}
	owners := &owners{tailnet: o.Tailnet, owner: self.User, seen: make(map[string]time.Time)}
	return endpoint{listener, owners.admit(routes(o.Config, false), o.Token)}, nil
}

// owners admits the devices of one Tailscale user, remembering each
// admitted address for a while.
type owners struct {
	tailnet Tailnet
	owner   int64

	mu   sync.Mutex
	seen map[string]time.Time
}

func (o *owners) admit(next http.Handler, token string) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Origin") != "" {
			fail(w, http.StatusForbidden, CodeForbidden, errors.New("browser requests are refused"))
			return
		}
		bearer := []byte(r.Header.Get("Authorization"))
		withToken := token != "" && subtle.ConstantTimeCompare(bearer, []byte("Bearer "+token)) == 1
		if err := o.check(r); err != nil && !withToken {
			fail(w, http.StatusUnauthorized, CodeUnauthorized, err)
			return
		}
		next.ServeHTTP(w, r)
	})
}

// check admits a request from a device of the owner.
func (o *owners) check(r *http.Request) error {
	host, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil {
		return err
	}
	o.mu.Lock()
	admitted := time.Since(o.seen[host]) < callerTTL
	o.mu.Unlock()
	if admitted {
		return nil
	}
	caller, err := o.tailnet.WhoIs(r.Context(), r.RemoteAddr)
	if err != nil {
		return fmt.Errorf("cannot tell who is calling: %w", err)
	}
	if caller.User != o.owner {
		return fmt.Errorf("%s is not a device of this server's owner", caller.Machine)
	}
	o.mu.Lock()
	o.seen[host] = time.Now()
	o.mu.Unlock()
	return nil
}
