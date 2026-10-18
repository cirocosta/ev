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
	// Listen is an optional TCP address for remote clients.
	Listen string
	// Token authenticates remote clients.
	Token string
	// Ready is called once the listeners accept connections.
	Ready func()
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
	listeners, err := listen(o)
	if err != nil {
		return err
	}
	defer func() { _ = os.Remove(o.Socket) }()
	servers := []*http.Server{newServer(ctx, Handler(o.Config, true, ""))}
	if len(listeners) > 1 {
		servers = append(servers, newServer(ctx, Handler(o.Config, false, o.Token)))
	}
	var wg sync.WaitGroup
	for i, server := range servers {
		wg.Go(func() { _ = server.Serve(listeners[i]) })
	}
	if o.Ready != nil {
		o.Ready()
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

func listen(o Options) ([]net.Listener, error) {
	_ = os.Remove(o.Socket)
	local, err := net.Listen("unix", o.Socket)
	if err != nil {
		return nil, fmt.Errorf("listen on %s: %w", o.Socket, err)
	}
	if err := os.Chmod(o.Socket, 0o600); err != nil {
		_ = local.Close()
		return nil, err
	}
	if o.Listen == "" {
		return []net.Listener{local}, nil
	}
	if o.Token == "" {
		_ = local.Close()
		return nil, errors.New("a TCP listener needs a token")
	}
	remote, err := net.Listen("tcp", o.Listen)
	if err != nil {
		_ = local.Close()
		return nil, err
	}
	return []net.Listener{local, remote}, nil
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
