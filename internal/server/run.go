package server

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"os"
	"sync"
	"syscall"
	"time"
)

// ErrRunning reports that another server holds the state directory.
var ErrRunning = errors.New("an ev server is already running")

const stopTimeout = 10 * time.Second

// Options configure Run.
type Options struct {
	Config
	// Lock is the file whose lock makes this the only server of its state.
	Lock string
	// Socket is the path of the local, trusted socket.
	Socket string
	// Listen is an optional TCP address for clients with the token.
	Listen string
	// Token authenticates clients of Listen, and of the tailnet listener
	// when they come from a device of another owner.
	Token string
	// Ready is called once the listeners accept connections, with the
	// tailnet address, which is empty when there is none.
	Ready func(tailnet string)
}

// endpoint serves one listener with one handler.
type endpoint struct {
	listener net.Listener
	handler  http.Handler
}

// Run serves until ctx ends or a trusted client stops the server, then
// stops every session.
func Run(ctx context.Context, o Options) error {
	unlock, err := lock(o.Lock)
	if err != nil {
		return err
	}
	defer unlock()
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	o.Shutdown = cancel
	endpoints, address, err := listen(ctx, o)
	if err != nil {
		return err
	}
	defer func() { _ = os.Remove(o.Socket) }()
	servers := make([]*http.Server, len(endpoints))
	var wg sync.WaitGroup
	for i, e := range endpoints {
		servers[i] = newServer(ctx, e.handler)
		wg.Go(func() { _ = servers[i].Serve(e.listener) })
	}
	if o.Ready != nil {
		o.Ready(address)
	}
	<-ctx.Done()
	stopCtx, stop := context.WithTimeout(context.Background(), stopTimeout)
	defer stop()
	for _, server := range servers {
		err = errors.Join(err, server.Shutdown(stopCtx))
	}
	wg.Wait()
	return errors.Join(err, o.Sessions.Shutdown())
}

// newServer serves handler with request contexts derived from ctx, so that
// event streams end when the server stops.
func newServer(ctx context.Context, handler http.Handler) *http.Server {
	return &http.Server{
		Handler:           handler,
		BaseContext:       func(net.Listener) context.Context { return ctx },
		ReadHeaderTimeout: 10 * time.Second,
	}
}

// listen opens the local socket, the token listener when asked for, and
// the tailnet listener when Tailscale runs. It returns the tailnet address.
func listen(ctx context.Context, o Options) ([]endpoint, string, error) {
	_ = os.Remove(o.Socket)
	local, err := net.Listen("unix", o.Socket)
	if err != nil {
		return nil, "", fmt.Errorf("listen on %s: %w", o.Socket, err)
	}
	endpoints := []endpoint{{local, Handler(o.Config, true, "")}}
	closeAll := func() {
		for _, e := range endpoints {
			_ = e.listener.Close()
		}
	}
	if err := os.Chmod(o.Socket, 0o600); err != nil {
		closeAll()
		return nil, "", err
	}
	if o.Listen != "" {
		remote, err := tokenListener(o)
		if err != nil {
			closeAll()
			return nil, "", err
		}
		endpoints = append(endpoints, endpoint{remote, Handler(o.Config, false, o.Token)})
	}
	if o.Tailnet == nil {
		return endpoints, "", nil
	}
	tailnet, err := listenTailnet(ctx, o)
	if err != nil {
		// a machine without Tailscale still serves locally.
		return endpoints, "", nil
	}
	return append(endpoints, tailnet), tailnet.listener.Addr().String(), nil
}

func tokenListener(o Options) (net.Listener, error) {
	if o.Token == "" {
		return nil, errors.New("a TCP listener needs a token")
	}
	return net.Listen("tcp", o.Listen)
}

// lock takes an exclusive lock on path without waiting.
func lock(path string) (func(), error) {
	file, err := os.OpenFile(path, os.O_RDWR|os.O_CREATE, 0o600)
	if err != nil {
		return nil, err
	}
	if err := syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		_ = file.Close()
		if errors.Is(err, syscall.EWOULDBLOCK) {
			return nil, ErrRunning
		}
		return nil, err
	}
	return func() { _ = file.Close() }, nil
}
